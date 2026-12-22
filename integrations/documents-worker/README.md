# Documents worker

[ERPForAll](https://erfora.org/) · [Document deployment guide](../../docs/documents-and-sign.md#deployment)

Choosing **Documents** in [Advanced setup](../../docs/install.md#choose-your-starting-applications) installs the ERP addon. Provision this separate worker for the PDF and OCR operations that require it. Follow the [Documents and Sign guide](../../docs/documents-and-sign.md) to verify the workflow with a sample file.

This executable runs the Documents addon's PDF operations and OCR outside the
server process. It reads local job files and local model files. Provision model
files before starting the server. Give the worker a private job directory and
run it under the deployment's CPU, memory and execution-time limits.

## Build

```sh
cargo build --release --locked --manifest-path integrations/documents-worker/Cargo.toml
```

Deploy `integrations/documents-worker/target/release/erp-documents-worker` and
set `documents_worker = "/absolute/path/to/erp-documents-worker"` in
`server.toml`. The default build includes both OCR engines.
Set `documents_worker_timeout_secs` to adjust the server's worker deadline.
It defaults to 180 seconds and accepts values from 1 to 3600.
Use `--no-default-features --features
pp-ocrv6-small` for a smaller CPU deployment, or `--no-default-features` for PDF
operations and text-layer extraction. On macOS, build with `--features metal`
and set `ERP_DOCUMENTS_UNLIMITED_DEVICE=metal` for Apple GPU acceleration.
The default device is `cpu`.

## Model files

For **PP-OCRv6 Small**, set `ERP_DOCUMENTS_PPOCR_MODEL_DIR` to the absolute path
of a directory with the following files. Use the original PaddlePaddle ONNX exports. The Rust
[qppocr engine](https://github.com/qinwenhui/qppocr) checks the detector and
recognizer weights at load time.

| File | Source |
| --- | --- |
| `small/det.onnx` | [PaddlePaddle PP-OCRv6 Small detector](https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/blob/28fe5895c24fd108c19eb3e8479f4ab385fbfc62/inference.onnx) |
| `small/rec.onnx` | [PaddlePaddle PP-OCRv6 Small recognizer](https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/blob/b8f84f0b80c529de40b4fbb3544b84fa7233a513/inference.onnx) |
| `small/dict.txt` | [PaddleOCR 3.7 recognition dictionary](https://github.com/PaddlePaddle/PaddleOCR/blob/v3.7.0/ppocr/utils/dict/ppocrv6_dict.txt) |
| `cls.onnx` (optional) | [PaddlePaddle text-line orientation model](https://huggingface.co/PaddlePaddle/PP-LCNet_x0_25_textline_ori_onnx/blob/aea1f18d97338aaf84b463f90192f2820524a00a/inference.onnx) |

PaddlePaddle publishes the PP-OCRv6 weights under Apache-2.0.

For **Baidu Unlimited-OCR-2**, set `ERP_DOCUMENTS_UNLIMITED_MODEL_DIR` to the
absolute path of a directory containing `config.json`, `tokenizer.json`,
`model.safetensors.index.json` and the two `.safetensors` shards from the
[official checkpoint](https://huggingface.co/baidu/Unlimited-OCR-2/tree/cb16b920ec2249c4b280f3aa67942e00b5099122).
Baidu publishes the checkpoint under MIT. The shards take about 6.7 GB on disk.
The worker uses [oar-ocr-vl 0.11.0](https://docs.rs/oar-ocr-vl/0.11.0/oar_ocr_vl/)
and Candle 0.11.1 for local inference. Size host memory and job deadlines for this
larger model. CPU mode uses F32 weights and needs about 13.4 GB for those weights
plus runtime memory. GPU mode may use 16-bit weights. Treat the model directory
as read-only while workers are running.

On the 18 GiB M3 Pro verification host, PP-OCRv6 Small recognized the test
image and scanned PDF. Unlimited-OCR-2 produced no result within 180 seconds
using Metal. A separate single-line test was still loading the decoder weights
at 8 minutes 28 seconds in a Metal residency-set commit. The local preview uses
PP-OCRv6 Small. Validate a representative scan on the intended inference host
before enabling the structured model there.

## File protocol

Run `erp-documents-worker request.json result.json` with paths in a private
job directory. Requests use one of these forms.

```json
{"operation":"extract_text","input":"/job/input.pdf","media_type":"application/pdf","engine":"pp-ocrv6-small"}
{"operation":"merge","inputs":["/job/first.pdf","/job/second.pdf"]}
{"operation":"split","input":"/job/input.pdf","groups":[[1,2],[3]]}
{"operation":"rotate","input":"/job/input.pdf","pages":[2],"degrees":90}
```

- Text extraction supports PDF, PNG and JPEG. Engine IDs are
  `pp-ocrv6-small` and `unlimited-ocr-2`. Searchable PDF pages use their
  text layer and scanned pages use the configured OCR engine. The result
  contains `text` and a page-ordered `pages` array with one-based `page`,
  `text` and `source` for each page. A source is `text_layer` or the engine
  ID. Unlimited-OCR-2 returns its page Markdown as text.
- Merge preserves input order. Split groups must partition all pages in order.
  Empty or omitted groups create a file per page. Rotation accepts 90, 180 or 270
  degrees clockwise. An empty or omitted page selection rotates every page.
- PDF results contain `outputs`, a list of derived filenames beside the
  result file. Merge and split produce reading copies and preserve self-contained
  links and outlines. Inputs requiring a signature, form or incompatible
  annotation to be discarded fail with the underlying PDF error.
- Consume output only after an exit status of zero. A nonzero status reports
  an error on stderr. Remove the entire job directory after either outcome.

Text extraction accepts at most 200 PDF pages and 512 KiB of output text.
Inputs are limited to 64 MiB per file, with a 256 MiB aggregate merge limit.
`erp-pdf` also applies its object, page and decompression limits during PDF edits.
