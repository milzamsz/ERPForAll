// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{FieldKind, MAX_OUTPUT_BYTES, MAX_PDF_BYTES, Mark, Placement, Result, WorkerError};
use base64::{Engine, engine::general_purpose::STANDARD};
use erp_pdf::{PageSelection, PdfErrorKind, PdfLimits, StampPlacement};
use lopdf::{
    Dictionary, Document, Object, ObjectId, Stream,
    content::{Content, Operation},
    dictionary,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

const MAX_DECODED_IMAGE: usize = 20 * 1024 * 1024;

struct Geometry {
    width: f64,
    height: f64,
    matrix: [f32; 6],
}

fn inherited<'a>(doc: &'a Document, mut page: ObjectId, key: &[u8]) -> Result<Option<&'a Object>> {
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(page) || seen.len() > 64 {
            return Err(WorkerError::Pdf);
        }
        let node = doc.get_dictionary(page).map_err(|_| WorkerError::Pdf)?;
        if let Ok(value) = node.get(key) {
            return resolve(doc, value).map(Some);
        }
        let Ok(parent) = node.get(b"Parent") else {
            return Ok(None);
        };
        page = parent.as_reference().map_err(|_| WorkerError::Pdf)?;
    }
}

fn resolve<'a>(doc: &'a Document, value: &'a Object) -> Result<&'a Object> {
    doc.dereference(value)
        .map(|(_, value)| value)
        .map_err(|_| WorkerError::Pdf)
}

fn number(doc: &Document, value: &Object) -> Result<f64> {
    let value = resolve(doc, value)?;
    match value {
        Object::Integer(n) => Ok(*n as f64),
        Object::Real(n) if n.is_finite() => Ok(f64::from(*n)),
        _ => Err(WorkerError::Pdf),
    }
}

fn bounds(doc: &Document, value: &Object) -> Result<[f64; 4]> {
    let array = value.as_array().map_err(|_| WorkerError::Pdf)?;
    let [a, b, c, d] = array.as_slice() else {
        return Err(WorkerError::Pdf);
    };
    let [a, b, c, d] = [
        number(doc, a)?,
        number(doc, b)?,
        number(doc, c)?,
        number(doc, d)?,
    ];
    Ok([a.min(c), b.min(d), a.max(c), b.max(d)])
}

fn geometry(doc: &Document, page: ObjectId) -> Result<Geometry> {
    let media = inherited(doc, page, b"MediaBox")?.ok_or(WorkerError::Pdf)?;
    let media = bounds(doc, media)?;
    let crop = match inherited(doc, page, b"CropBox")? {
        Some(crop) => bounds(doc, crop)?,
        None => media,
    };
    let [x0, y0, x1, y1] = [
        media[0].max(crop[0]),
        media[1].max(crop[1]),
        media[2].min(crop[2]),
        media[3].min(crop[3]),
    ];
    let w = x1 - x0;
    let h = y1 - y0;
    if !(1.0..=20_000.0).contains(&w)
        || !(1.0..=20_000.0).contains(&h)
        || [x0, y0, x1, y1].iter().any(|n| n.abs() > 100_000.0)
    {
        return Err(WorkerError::Pdf);
    }
    let rotate = inherited(doc, page, b"Rotate")?
        .map(Object::as_i64)
        .transpose()
        .map_err(|_| WorkerError::Pdf)?
        .unwrap_or(0)
        .rem_euclid(360);
    // The placement API divides its scale by the target page's UserUnit. The
    // normalized dimensions here already represent default PDF coordinates.
    let unit = doc
        .get_dictionary(page)
        .map_err(|_| WorkerError::Pdf)?
        .get(b"UserUnit")
        .ok()
        .map(|value| number(doc, value))
        .transpose()?
        .unwrap_or(1.0);
    if !(0.001..=1000.0).contains(&unit) {
        return Err(WorkerError::Pdf);
    }
    let (width, height, matrix) = match rotate {
        0 => (w, h, [unit, 0., 0., unit, x0, y0]),
        90 => (h, w, [0., unit, -unit, 0., x1, y0]),
        180 => (w, h, [-unit, 0., 0., -unit, x1, y1]),
        270 => (h, w, [0., -unit, unit, 0., x0, y1]),
        _ => return Err(WorkerError::Pdf),
    };
    Ok(Geometry {
        width,
        height,
        matrix: matrix.map(|n| n as f32),
    })
}

fn dictionary<'a>(doc: &'a Document, value: &'a Object) -> Result<&'a Dictionary> {
    resolve(doc, value)?.as_dict().map_err(|_| WorkerError::Pdf)
}

/// Whether `action` only moves the reader to a place or opens a web address.
fn navigation(doc: &Document, action: &Object) -> Result<bool> {
    let action = dictionary(doc, action)?;
    let kind = action.get(b"S").map_err(|_| WorkerError::Pdf)?;
    Ok(!action.has(b"Next") && matches!(resolve(doc, kind)?.as_name(), Ok(b"GoTo" | b"URI")))
}

/// Accept only a PDF that looks the same to everybody. Links and an opening page do not change
/// what a page shows; scripts, form fields, layers and other annotations can.
fn static_pdf(doc: &Document) -> Result<()> {
    if doc.trailer.has(b"Encrypt") || doc.is_encrypted() || doc.was_encrypted() {
        return Err(WorkerError::Encrypted);
    }
    let catalog = doc.catalog().map_err(|_| WorkerError::Pdf)?;
    if catalog.has(b"AcroForm") || catalog.has(b"Perms") || catalog.has(b"DSS") {
        return Err(WorkerError::Form);
    }
    if catalog.has(b"OCProperties") {
        return Err(WorkerError::Layers);
    }
    if catalog.has(b"AA") {
        return Err(WorkerError::Active);
    }
    if let Ok(names) = catalog.get(b"Names")
        && dictionary(doc, names)?
            .iter()
            .any(|(key, _)| key != b"Dests")
    {
        return Err(WorkerError::Active);
    }
    if let Ok(open) = catalog.get(b"OpenAction") {
        // Anything but an action dictionary is a destination.
        let open = resolve(doc, open)?;
        if open.as_dict().is_ok() && !navigation(doc, open)? {
            return Err(WorkerError::Active);
        }
    }
    let pages = doc.get_pages();
    if pages.is_empty() || pages.len() > 1000 {
        return Err(WorkerError::Pdf);
    }
    for id in pages.values() {
        let page = doc.get_dictionary(*id).map_err(|_| WorkerError::Pdf)?;
        if page.has(b"AA") {
            return Err(WorkerError::Active);
        }
        let Ok(annotations) = page.get(b"Annots") else {
            continue;
        };
        for annotation in resolve(doc, annotations)?
            .as_array()
            .map_err(|_| WorkerError::Pdf)?
        {
            let annotation = dictionary(doc, annotation)?;
            let kind = annotation.get(b"Subtype").map_err(|_| WorkerError::Pdf)?;
            match resolve(doc, kind)?.as_name() {
                Ok(b"Link") => {}
                Ok(b"Widget") => return Err(WorkerError::Form),
                _ => return Err(WorkerError::Annotation),
            }
            if annotation.has(b"AA")
                || match annotation.get(b"A") {
                    Ok(action) => !navigation(doc, action)?,
                    Err(_) => false,
                }
            {
                return Err(WorkerError::Active);
            }
        }
    }
    Ok(())
}

fn load(pdf: &[u8]) -> Result<Document> {
    if pdf.len() > MAX_PDF_BYTES || !pdf.starts_with(b"%PDF-") {
        return Err(WorkerError::Pdf);
    }
    Document::load_mem(pdf).map_err(|error| match error {
        lopdf::Error::Decryption(_) => WorkerError::Encrypted,
        _ => WorkerError::Pdf,
    })
}

/// A dry run of [`apply`]: `marks` as they are, and for each of `fields` the values it may get.
/// Pictures scale to their field, so a tick stands for them.
pub(crate) fn validate(pdf: Vec<u8>, fields: Vec<Placement>, mut marks: Vec<Mark>) -> Result<()> {
    for mut placement in fields {
        let values = match placement.kind {
            FieldKind::Selection | FieldKind::Radio => std::mem::take(&mut placement.options),
            FieldKind::Date => vec!["2000-12-31".to_owned()],
            FieldKind::Text => vec!["x".to_owned()],
            FieldKind::Signature | FieldKind::Initials | FieldKind::Stamp | FieldKind::Checkbox => {
                placement.kind = FieldKind::Checkbox;
                vec!["true".to_owned()]
            }
        };
        marks.extend(values.into_iter().map(|value| Mark {
            placement: placement.clone(),
            value,
        }));
    }
    apply(pdf, marks).map(drop)
}

pub(crate) fn apply(mut pdf: Vec<u8>, marks: Vec<Mark>) -> Result<Vec<u8>> {
    let doc = load(&pdf)?;
    static_pdf(&doc)?;
    let pages = doc.get_pages();
    let mut prepared = BTreeMap::new();
    for mark in marks {
        let page = pages.get(&mark.placement.page).ok_or(WorkerError::Mark)?;
        prepared
            .entry(mark.placement.page)
            .or_insert_with(|| (*page, Vec::new()))
            .1
            .push(mark);
    }
    let mut overlays = Vec::with_capacity(prepared.len());
    for (page, (id, marks)) in prepared {
        let geometry = geometry(&doc, id)?;
        let bytes = make_overlay(&geometry, &marks)?;
        overlays.push((page, geometry.matrix, bytes));
    }
    drop(doc);
    let limits = PdfLimits::default();
    for (page, matrix, overlay) in overlays {
        let page = PageSelection::new(vec![page], &limits).map_err(|_| WorkerError::Mark)?;
        let placement = StampPlacement::new(matrix).map_err(|_| WorkerError::Mark)?;
        let mut out = Vec::new();
        erp_pdf::stamp(&pdf, &overlay, &page, &placement, &limits, &mut |bytes| {
            if out.len().saturating_add(bytes.len()) > MAX_OUTPUT_BYTES {
                return Err(std::io::Error::other("Stamped PDF exceeds its limit."));
            }
            out.extend_from_slice(bytes);
            Ok(())
        })
        .map_err(|error| match error.kind() {
            // The library names no kind for it; a test of the served worker holds the text.
            PdfErrorKind::Unsupported if error.to_string().contains("archival") => {
                WorkerError::Archive
            }
            _ => WorkerError::Pdf,
        })?;
        pdf = out;
    }
    Ok(pdf)
}

fn position(p: &Placement, geom: &Geometry) -> Result<[f64; 4]> {
    if ![p.x, p.y, p.width, p.height]
        .iter()
        .all(|n| (0.0..=1.0).contains(n))
        || p.x + p.width > 1.0 + f64::EPSILON
        || p.y + p.height > 1.0 + f64::EPSILON
        || p.width < 0.001
        || p.height < 0.001
    {
        return Err(WorkerError::Mark);
    }
    Ok([
        p.x * geom.width,
        (1.0 - p.y - p.height) * geom.height,
        p.width * geom.width,
        p.height * geom.height,
    ])
}

fn op(operator: &str, values: &[f64]) -> Operation {
    Operation::new(
        operator,
        values.iter().map(|n| Object::Real(*n as f32)).collect(),
    )
}

fn make_overlay(geom: &Geometry, marks: &[Mark]) -> Result<Vec<u8>> {
    let mut out = Document::with_version("1.7");
    let mut drawing = Vec::new();
    let fonts = dictionary! { "F1"=> dictionary!{ "Type"=>"Font", "Subtype"=>"Type1", "BaseFont"=>"Helvetica", "Encoding"=>"WinAnsiEncoding" } };
    let mut images = Dictionary::new();
    for (index, mark) in marks.iter().enumerate() {
        let geometry = position(&mark.placement, geom)?;
        match mark.placement.kind {
            FieldKind::Signature | FieldKind::Initials | FieldKind::Stamp => {
                let image = raster(&mut out, &mark.value)?;
                let name = format!("Mark{index}").into_bytes();
                images.set(name.clone(), image.id);
                let [x, y, w, h] = geometry;
                let scale = (w / f64::from(image.width)).min(h / f64::from(image.height));
                let fit_w = scale * f64::from(image.width);
                let fit_h = scale * f64::from(image.height);
                drawing.push(op("q", &[]));
                drawing.push(op(
                    "cm",
                    &[
                        fit_w,
                        0.,
                        0.,
                        fit_h,
                        x + (w - fit_w) / 2.,
                        y + (h - fit_h) / 2.,
                    ],
                ));
                drawing.push(Operation::new("Do", vec![Object::Name(name)]));
                drawing.push(op("Q", &[]));
            }
            FieldKind::Checkbox => {
                if mark.value == "true" {
                    let [x, y, w, h] = geometry;
                    drawing.push(op("q", &[]));
                    drawing.push(op("RG", &[0.10, 0.16, 0.25]));
                    drawing.push(op("w", &[w.min(h) / 11.]));
                    drawing.push(op("m", &[x + 0.12 * w, y + 0.48 * h]));
                    drawing.push(op("l", &[x + 0.40 * w, y + 0.18 * h]));
                    drawing.push(op("l", &[x + 0.88 * w, y + 0.82 * h]));
                    drawing.push(op("S", &[]));
                    drawing.push(op("Q", &[]));
                } else if mark.value != "false" {
                    return Err(WorkerError::Mark);
                }
            }
            FieldKind::Text | FieldKind::Date | FieldKind::Selection | FieldKind::Radio => {
                text(&mut drawing, &mark.value, geometry, mark.placement.page)?
            }
        }
    }
    let stream = Content {
        operations: drawing,
    }
    .encode()
    .map_err(|_| WorkerError::Mark)?;
    let contents = out.add_object(Stream::new(Dictionary::new(), stream));
    let pages = out.new_object_id();
    let page = out.add_object(dictionary!{
        "Type"=>"Page", "Parent"=>pages,
        "MediaBox"=>vec![0.into(),0.into(),Object::Real(geom.width as f32),Object::Real(geom.height as f32)],
        "Contents"=>contents, "Resources"=>dictionary!{"Font"=>fonts,"XObject"=>images}
    });
    out.objects.insert(
        pages,
        Object::Dictionary(
            dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(page)],"Count"=>1},
        ),
    );
    let catalog = out.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    out.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    out.save_to(&mut bytes).map_err(|_| WorkerError::Mark)?;
    Ok(bytes)
}

/// Break `value` at words into lines of at most `columns` characters, and a longer word anywhere.
fn wrap(value: &str, columns: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in value.split('\n') {
        let mut line = String::new();
        let mut used = 0;
        for word in paragraph.split_whitespace() {
            let word = word.chars().collect::<Vec<_>>();
            for (index, part) in word.chunks(columns).enumerate() {
                let space = usize::from(index == 0 && used > 0);
                if used + space + part.len() > columns {
                    lines.push(std::mem::take(&mut line));
                    used = 0;
                } else if space == 1 {
                    line.push(' ');
                    used += 1;
                }
                line.extend(part);
                used += part.len();
            }
        }
        lines.push(line);
    }
    lines
}

/// The lines and the font size that fit `value` into a box. The signer's own lines stay as long
/// as they are readable; otherwise the text is wrapped at the largest size that fits.
fn layout(value: &str, w: f64, h: f64) -> Option<(Vec<String>, f64)> {
    // A character is at most as wide as the font size.
    let (room, height) = (w * 0.94, h * 0.8 / 1.2);
    let longest = |parts: &mut dyn Iterator<Item = &str>| {
        parts.map(|part| part.chars().count()).max().unwrap_or(1) as f64
    };
    let own = value.split('\n').map(str::to_owned).collect::<Vec<_>>();
    let size = (height / own.len() as f64)
        .min(room / longest(&mut value.split('\n')))
        .min(16.0);
    if size >= 6.0 {
        return Some((own, size));
    }
    let word = room / longest(&mut value.split_whitespace());
    let mut size = height.min(16.0);
    if word >= 2.0 {
        size = size.min(word); // Split a word only when it cannot fit in one piece.
    }
    while size >= 2.0 {
        let columns = (room / size + 1e-6) as usize;
        if columns > 0 {
            let lines = wrap(value, columns);
            if lines.len() as f64 * size <= height {
                return Some((lines, size));
            }
        }
        if size == 2.0 {
            break;
        }
        size = (size * 0.97).max(2.0);
    }
    None
}

fn text(
    drawing: &mut Vec<Operation>,
    value: &str,
    [x, y, w, h]: [f64; 4],
    page: u32,
) -> Result<()> {
    let value = value.trim();
    if value.is_empty() || value.len() > 4096 {
        return Err(WorkerError::Mark);
    }
    let (lines, size) = layout(value, w, h).ok_or(WorkerError::Fit { page })?;
    let baseline = y + h / 2. + (lines.len() as f64 - 1.) * size * 0.6 - size * 0.30;
    drawing.push(op("q", &[]));
    drawing.push(op("re", &[x, y, w, h]));
    drawing.push(op("W", &[]));
    drawing.push(op("n", &[]));
    drawing.push(op("rg", &[0.10, 0.16, 0.25]));
    drawing.push(op("BT", &[]));
    drawing.push(Operation::new(
        "Tf",
        vec![Object::Name(b"F1".to_vec()), Object::Real(size as f32)],
    ));
    for (index, line) in lines.iter().enumerate() {
        let (bytes, _, unmappable) = encoding_rs::WINDOWS_1252.encode(line);
        if unmappable {
            return Err(WorkerError::Mark);
        }
        drawing.push(op(
            "Tm",
            &[
                1.,
                0.,
                0.,
                1.,
                x + w * 0.03,
                baseline - index as f64 * size * 1.2,
            ],
        ));
        drawing.push(Operation::new(
            "Tj",
            vec![Object::string_literal(bytes.into_owned())],
        ));
    }
    drawing.push(op("ET", &[]));
    drawing.push(op("Q", &[]));
    Ok(())
}

struct Raster {
    id: ObjectId,
    width: u32,
    height: u32,
}

fn raster(doc: &mut Document, value: &str) -> Result<Raster> {
    let base64 = value
        .strip_prefix("data:image/png;base64,")
        .ok_or(WorkerError::Mark)?;
    if base64.len() > 2 * 1024 * 1024 {
        return Err(WorkerError::Mark);
    }
    let bytes = STANDARD.decode(base64).map_err(|_| WorkerError::Mark)?;
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_DECODED_IMAGE,
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|_| WorkerError::Mark)?;
    let capacity = reader
        .output_buffer_size()
        .filter(|capacity| *capacity <= MAX_DECODED_IMAGE)
        .ok_or(WorkerError::Mark)?;
    let mut buffer = vec![0; capacity];
    let image = reader
        .next_frame(&mut buffer)
        .map_err(|_| WorkerError::Mark)?;
    if image.width == 0
        || image.height == 0
        || image.width > 4096
        || image.height > 4096
        || u64::from(image.width) * u64::from(image.height) > 4_000_000
    {
        return Err(WorkerError::Mark);
    }
    let mut rgb = Vec::new();
    let mut alpha = Vec::new();
    let source = &buffer[..image.buffer_size()];
    match image.color_type {
        png::ColorType::Rgb => rgb.extend_from_slice(source),
        png::ColorType::Rgba => {
            for p in source.as_chunks::<4>().0 {
                rgb.extend_from_slice(&p[..3]);
                alpha.push(p[3]);
            }
        }
        png::ColorType::Grayscale => {
            for v in source {
                rgb.extend_from_slice(&[*v; 3]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for p in source.as_chunks::<2>().0 {
                rgb.extend_from_slice(&[p[0]; 3]);
                alpha.push(p[1]);
            }
        }
        png::ColorType::Indexed => return Err(WorkerError::Mark),
    }
    let mut image_dict = dictionary! {
        "Type"=>"XObject","Subtype"=>"Image","ColorSpace"=>"DeviceRGB","BitsPerComponent"=>8,
        "Width"=>i64::from(image.width),"Height"=>i64::from(image.height)
    };
    if !alpha.is_empty() {
        if !alpha.iter().any(|v| *v != 0) {
            return Err(WorkerError::Mark);
        }
        let mut mask = Stream::new(
            dictionary! {
                "Type"=>"XObject","Subtype"=>"Image","ColorSpace"=>"DeviceGray","BitsPerComponent"=>8,
                "Width"=>i64::from(image.width),"Height"=>i64::from(image.height)
            },
            alpha,
        );
        mask.compress().map_err(|_| WorkerError::Mark)?;
        image_dict.set("SMask", doc.add_object(mask));
    }
    let mut stream = Stream::new(image_dict, rgb);
    stream.compress().map_err(|_| WorkerError::Mark)?;
    Ok(Raster {
        id: doc.add_object(stream),
        width: image.width,
        height: image.height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Placement;

    fn sample(geom: &Geometry) -> Vec<u8> {
        make_overlay(geom, &[]).expect("fixture PDF")
    }

    #[test]
    fn long_text_is_wrapped_at_words_to_the_size_of_its_field() {
        // The field that the editor places, on A4.
        let (w, h) = (595.28 * 0.23, 841.89 * 0.06);
        let address =
            "Jl. Jenderal Sudirman Kav. 52-53, Senayan, Kebayoran Baru, Jakarta Selatan 12190";
        assert_eq!(address.len(), 80);
        let (lines, size) = layout(address, w, h).expect("the address fits");
        assert!(lines.len() > 1 && size >= 5.0, "{size}: {lines:?}");
        assert_eq!(lines.join(" "), address);
        assert!(lines.len() as f64 * size * 1.2 <= h * 0.8 + 1e-6);

        // Readable text keeps the lines of the signer, and a tiny field still takes a date.
        assert_eq!(
            layout("Dara\nJakarta", w, h).expect("two lines").0,
            ["Dara", "Jakarta"]
        );
        assert_eq!(
            layout("2026-12-26", 40., 12.).expect("a date").0,
            ["2026-12-26"]
        );

        // A word that cannot fit in one piece is split.
        let number = "9".repeat(200);
        assert_eq!(layout(&number, w, h).expect("split").0.concat(), number);
        assert!(layout(&"agreed ".repeat(585), w, h).is_none());
    }

    #[test]
    fn stamps_text_into_an_unsigned_page_and_refuses_out_of_range_placement() {
        let page = Geometry {
            width: 200.,
            height: 300.,
            matrix: [1., 0., 0., 1., 0., 0.],
        };
        let make = |target| Mark {
            placement: Placement {
                key: "terms".into(),
                role: "member".into(),
                page: target,
                x: 0.1,
                y: 0.2,
                width: 0.6,
                height: 0.1,
                kind: FieldKind::Text,
                required: true,
                options: Vec::new(),
            },
            value: "Reviewed by Dara".into(),
        };
        let pdf = apply(sample(&page), vec![make(1)]).expect("displayed text is stamped");
        let doc = Document::load_mem(&pdf).expect("read stamped PDF");
        assert_eq!(doc.get_pages().len(), 1);
        assert!(pdf.windows(16).any(|bytes| bytes == b"Reviewed by Dara"));
        assert!(matches!(
            apply(sample(&page), vec![make(2)]),
            Err(WorkerError::Mark)
        ));
    }

    #[test]
    fn rotated_crop_geometry_uses_the_displayed_axes() {
        let page = Geometry {
            width: 200.,
            height: 300.,
            matrix: [1., 0., 0., 1., 0., 0.],
        };
        let mut doc = Document::load_mem(&sample(&page)).expect("fixture PDF");
        let id = *doc.get_pages().get(&1).expect("fixture page");
        let root = doc
            .get_object_mut(id)
            .and_then(Object::as_dict_mut)
            .expect("fixture page dictionary");
        root.set(
            "CropBox",
            vec![
                Object::Integer(10),
                Object::Integer(20),
                Object::Integer(110),
                Object::Integer(220),
            ],
        );
        root.set("Rotate", 90);
        root.set("UserUnit", 2);
        let result = geometry(&doc, id).expect("valid page geometry");
        assert_eq!((result.width, result.height), (200., 100.));
        assert_eq!(result.matrix, [0., 2., -2., 0., 110., 20.]);
    }
}
