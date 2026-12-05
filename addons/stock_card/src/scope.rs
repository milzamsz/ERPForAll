// SPDX-License-Identifier: MIT OR Apache-2.0
//! The options of a stock card, the locations and domains they resolve to, and the pure rules that
//! classify a done move line against the scope.
//!
//! A done line counts when exactly one of its two locations is in the scope: it is incoming when the
//! destination is in and the source is out, outgoing the other way round. A line between two
//! locations of the scope changes no balance of the scope and is ignored.

use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Map, Value as Json, json};

/// The provider's own option keys; anything else is refused.
pub const KEYS: [&str; 7] = [
    "warehouse_id",
    "location_id",
    "include_children",
    "product_ids",
    "categ_ids",
    "lot_ids",
    "show_no_moves",
];

/// The most ids one list option may hold.
const MAX_IDS: usize = 5_000;

fn invalid(message: impl Into<String>) -> Error {
    Error::validation(message.into())
}

/// The options of one card, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardOptions {
    /// All internal and transit locations under this warehouse's view location.
    pub warehouse: Option<i64>,
    /// One location (internal or transit); wins over no warehouse.
    pub location: Option<i64>,
    /// Count the sub-locations of `location`.
    pub include_children: bool,
    /// Only these products.
    pub products: Vec<i64>,
    /// Only products of these categories and their sub-categories.
    pub categories: Vec<i64>,
    /// Only these lots or serial numbers.
    pub lots: Vec<i64>,
    /// Also list products with no opening balance and no move.
    pub show_no_moves: bool,
}

fn id_option(map: &Map<String, Json>, key: &str) -> Result<Option<i64>> {
    match map.get(key) {
        None | Some(Json::Null | Json::Bool(false)) => Ok(None),
        Some(Json::Number(n)) => match n.as_i64() {
            Some(id) if id > 0 => Ok(Some(id)),
            _ => Err(invalid(format!(
                "Stock Card option {key} must be a record id."
            ))),
        },
        Some(_) => Err(invalid(format!(
            "Stock Card option {key} must be a record id."
        ))),
    }
}

fn ids_option(map: &Map<String, Json>, key: &str) -> Result<Vec<i64>> {
    let items = match map.get(key) {
        None | Some(Json::Null | Json::Bool(false)) => return Ok(Vec::new()),
        Some(Json::Array(items)) => items,
        Some(_) => {
            return Err(invalid(format!(
                "Stock Card option {key} must be a list of record ids."
            )));
        }
    };
    if items.len() > MAX_IDS {
        return Err(invalid(format!(
            "Stock Card option {key} holds more than {MAX_IDS} ids."
        )));
    }
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        match item.as_i64() {
            Some(id) if id > 0 => {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            _ => {
                return Err(invalid(format!(
                    "Stock Card option {key} must be a list of record ids."
                )));
            }
        }
    }
    ids.sort_unstable();
    Ok(ids)
}

fn flag_option(map: &Map<String, Json>, key: &str) -> Result<Option<bool>> {
    match map.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(invalid(format!(
            "Stock Card option {key} must be true or false."
        ))),
    }
}

impl CardOptions {
    /// Check the provider options of the report.
    ///
    /// # Errors
    /// `Validation` naming an unknown key, a wrongly typed value, both a warehouse and a location, or
    /// `include_children` switched off without a location.
    pub fn parse(map: &Map<String, Json>) -> Result<Self> {
        if let Some(unknown) = map.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(invalid(format!("The Stock Card has no option {unknown}.")));
        }
        let warehouse = id_option(map, "warehouse_id")?;
        let location = id_option(map, "location_id")?;
        if warehouse.is_some() && location.is_some() {
            return Err(invalid("Choose a warehouse or a location, not both."));
        }
        let include_children = flag_option(map, "include_children")?.unwrap_or(true);
        if !include_children && location.is_none() {
            return Err(invalid(
                "The Stock Card option include_children needs a location.",
            ));
        }
        Ok(Self {
            warehouse,
            location,
            include_children,
            products: ids_option(map, "product_ids")?,
            categories: ids_option(map, "categ_ids")?,
            lots: ids_option(map, "lot_ids")?,
            show_no_moves: flag_option(map, "show_no_moves")?.unwrap_or(false),
        })
    }

    /// The options with every default written out, as the screen keeps them.
    pub fn to_map(&self) -> Map<String, Json> {
        let mut map = Map::new();
        map.insert("warehouse_id".into(), json!(self.warehouse));
        map.insert("location_id".into(), json!(self.location));
        map.insert("include_children".into(), json!(self.include_children));
        map.insert("product_ids".into(), json!(self.products));
        map.insert("categ_ids".into(), json!(self.categories));
        map.insert("lot_ids".into(), json!(self.lots));
        map.insert("show_no_moves".into(), json!(self.show_no_moves));
        map
    }

    /// Whether the scope is the whole company (no warehouse, no location).
    pub fn whole_company(&self) -> bool {
        self.warehouse.is_none() && self.location.is_none()
    }
}

/// Which way a done line moves the stock of the scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Into the scope.
    In,
    /// Out of the scope.
    Out,
}

/// The direction of a line whose source and destination are (not) in the scope; `None` when it stays
/// inside or outside the scope as a whole.
pub fn classify(source_in_scope: bool, destination_in_scope: bool) -> Option<Direction> {
    match (source_in_scope, destination_in_scope) {
        (false, true) => Some(Direction::In),
        (true, false) => Some(Direction::Out),
        _ => None,
    }
}

/// The domain items (an implicit `and`) of the lines going `direction` through `locations`.
pub fn direction_items(direction: Direction, locations: &[i64]) -> Vec<Json> {
    let (dest, source) = match direction {
        Direction::In => ("in", "not in"),
        Direction::Out => ("not in", "in"),
    };
    vec![
        json!(["location_dest_id", dest, locations]),
        json!(["location_id", source, locations]),
    ]
}

/// The domain of the locations of the scope: internal and transit locations of the company (archived
/// ones too, they may still hold stock), under the warehouse's view location or the chosen location.
pub fn location_domain(
    company: i64,
    options: &CardOptions,
    warehouse_view: Option<i64>,
) -> Result<Json> {
    let mut items = vec![
        json!(["company_id", "in", [company, false]]),
        json!(["usage", "in", ["internal", "transit"]]),
        json!(["active", "in", [true, false]]),
    ];
    match (options.location, warehouse_view) {
        (Some(location), _) if options.include_children => {
            items.push(json!(["id", "child_of", [location]]));
        }
        (Some(location), _) => items.push(json!(["id", "=", location])),
        (None, Some(view)) => items.push(json!(["id", "child_of", [view]])),
        (None, None) if options.warehouse.is_some() => {
            return Err(invalid("The warehouse has no view location."));
        }
        (None, None) => {}
    }
    Ok(Json::Array(items))
}

/// `YYYY-MM-DD`.
pub fn day(date: Date) -> String {
    let (y, m, d) = date.ymd();
    format!("{y:04}-{m:02}-{d:02}")
}

/// The part of the card's time line a read covers: from the start of `from`'s day (local time of the
/// caller), to the end of `to`'s day, and before an exact `(done_at, id)` key.
///
/// A date-only text in a domain is read in the caller's time zone, widened to the whole day for the
/// upper bound; a full datetime text is read as the UTC instant it names.
#[derive(Debug, Clone, Copy, Default)]
pub struct Window {
    /// First day.
    pub from: Option<Date>,
    /// Last day.
    pub to: Option<Date>,
    /// Only lines strictly before this `(done_at, line id)`.
    pub before: Option<(DateTime, i64)>,
}

/// A datetime as the exact UTC instant a domain reads, microseconds kept.
pub fn stamp(at: DateTime) -> String {
    let (h, m, s, micro) = at.time();
    format!("{} {h:02}:{m:02}:{s:02}.{micro:06}", at.date())
}

impl Window {
    /// The window's domain items, flat prefix tokens under an implicit `and`.
    pub fn items(&self) -> Vec<Json> {
        let mut items = Vec::new();
        if let Some(from) = self.from {
            items.push(json!(["done_at", ">=", day(from)]));
        }
        if let Some(to) = self.to {
            items.push(json!(["done_at", "<=", day(to)]));
        }
        if let Some((at, id)) = self.before {
            let at = stamp(at);
            items.extend([
                json!("|"),
                json!(["done_at", "<", at]),
                json!("&"),
                json!(["done_at", "=", at]),
                json!(["id", "<", id]),
            ]);
        }
        items
    }
}

/// The domain tokens of the lines going either way through `locations`.
pub fn either_direction(locations: &[i64]) -> Vec<Json> {
    let mut items = vec![json!("|"), json!("&")];
    items.extend(direction_items(Direction::In, locations));
    items.push(json!("&"));
    items.extend(direction_items(Direction::Out, locations));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(value: Json) -> Map<String, Json> {
        match value {
            Json::Object(map) => map,
            other => panic!("not an object: {other}"),
        }
    }

    #[test]
    fn a_line_counts_only_when_one_side_is_in_the_scope() {
        assert_eq!(classify(false, true), Some(Direction::In));
        assert_eq!(classify(true, false), Some(Direction::Out));
        assert_eq!(classify(true, true), None);
        assert_eq!(classify(false, false), None);
    }

    #[test]
    fn options_have_defaults_and_refuse_what_they_do_not_know() {
        let o = CardOptions::parse(&map(json!({}))).unwrap();
        assert!(o.include_children && !o.show_no_moves && o.whole_company());
        let full = CardOptions::parse(&map(json!({
            "location_id": 4, "include_children": false, "product_ids": [3, 1, 3],
            "categ_ids": [], "lot_ids": [9], "show_no_moves": true
        })))
        .unwrap();
        assert_eq!(full.location, Some(4));
        assert_eq!(full.products, [1, 3]);
        assert_eq!(full.lots, [9]);
        assert!(!full.whole_company());
        // the normalized form parses back to the same options
        assert_eq!(CardOptions::parse(&full.to_map()).unwrap(), full);
        for bad in [
            json!({"nope": 1}),
            json!({"warehouse_id": "x"}),
            json!({"warehouse_id": 1, "location_id": 2}),
            json!({"include_children": false}),
            json!({"product_ids": [0]}),
            json!({"product_ids": 5}),
            json!({"show_no_moves": 1}),
        ] {
            assert!(CardOptions::parse(&map(bad.clone())).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_location_domain_follows_the_scope() {
        let whole = CardOptions::parse(&map(json!({}))).unwrap();
        let domain = location_domain(7, &whole, None).unwrap();
        assert_eq!(domain.as_array().unwrap().len(), 3);
        let sub = CardOptions::parse(&map(json!({"location_id": 4}))).unwrap();
        assert!(
            location_domain(7, &sub, None)
                .unwrap()
                .to_string()
                .contains("child_of")
        );
        let exact =
            CardOptions::parse(&map(json!({"location_id": 4, "include_children": false}))).unwrap();
        assert!(
            location_domain(7, &exact, None)
                .unwrap()
                .to_string()
                .contains("\"id\",\"=\",4")
        );
        let wh = CardOptions::parse(&map(json!({"warehouse_id": 2}))).unwrap();
        assert!(
            location_domain(7, &wh, Some(11))
                .unwrap()
                .to_string()
                .contains("[11]")
        );
        assert!(location_domain(7, &wh, None).is_err());
    }

    #[test]
    fn directions_read_the_two_sides_of_the_scope() {
        let items = direction_items(Direction::In, &[1, 2]);
        assert_eq!(items[0], json!(["location_dest_id", "in", [1, 2]]));
        assert_eq!(items[1], json!(["location_id", "not in", [1, 2]]));
        let items = direction_items(Direction::Out, &[1, 2]);
        assert_eq!(items[0], json!(["location_dest_id", "not in", [1, 2]]));
    }

    #[test]
    fn a_window_names_its_bounds_and_its_exact_key() {
        let from = Date::from_ymd(2026, 11, 1).unwrap();
        let to = Date::from_ymd(2026, 11, 30).unwrap();
        let items = Window {
            from: Some(from),
            to: Some(to),
            before: None,
        }
        .items();
        assert_eq!(
            items,
            [
                json!(["done_at", ">=", "2026-11-01"]),
                json!(["done_at", "<=", "2026-11-30"])
            ]
        );
        let at = DateTime::from_parts(Date::from_ymd(2026, 11, 5).unwrap(), 10, 30, 15, 250_000)
            .unwrap();
        let keyed = Window {
            before: Some((at, 42)),
            ..Window::default()
        }
        .items();
        assert_eq!(keyed.len(), 5);
        assert_eq!(
            keyed[1],
            json!(["done_at", "<", "2026-11-05 10:30:15.250000"])
        );
        assert_eq!(keyed[4], json!(["id", "<", 42]));
        assert!(Window::default().items().is_empty());
    }
}
