// SPDX-License-Identifier: MIT OR Apache-2.0
//! The extension point that lets another addon put values (cost) on the card without the card knowing
//! about accounting.
//!
//! An addon registers a [`CardValues`] with [`card_values_declarations!`]; the registration counts only
//! where that addon is installed, as a report provider's does. The card asks it only when the report
//! has one of the [`VALUE_LABELS`] among the columns the caller may see: a column with `groups` is
//! dropped by the engine for a caller outside them, so for such a caller nothing here runs and no
//! valuation is read.
//!
//! The card owns the order of the rows, the paging and the quantities. The hook answers three
//! questions: what the products are worth at the edges of the period ([`ValueSession::products`]),
//! what each row of a page is worth, what was worth before the page, and which dated revaluation rows
//! (a landed cost, a cost correction) fall in the page's time window ([`ValueSession::page`]).

use erp_addon_reporting::provider::ReportCx;
use erp_sdk::prelude::*;
use erp_sdk::{AddonDescriptor, BoxFuture};
use std::collections::BTreeMap;

/// The column labels a [`CardValues`] fills. A report may carry them only through an addon that
/// registers one.
pub const VALUE_LABELS: [&str; 4] = ["unit_cost", "value_in", "value_out", "balance_value"];

/// What the card tells the hook about one call.
#[derive(Debug, Clone)]
pub struct ValueScope {
    /// The one company of the card.
    pub company: i64,
    /// Its currency.
    pub currency: i64,
    /// Decimal places of the currency.
    pub currency_scale: u32,
    /// Whether the scope is the whole company (no warehouse, no location).
    pub whole_company: bool,
    /// The locations of the scope.
    pub locations: Vec<i64>,
    /// First day of the period.
    pub from: Date,
    /// Last day of the period.
    pub to: Date,
    /// The lots of the lot filter, if any.
    pub lots: Vec<i64>,
}

/// What one product is worth at the edges of the period, and what moved in and out of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProductValue {
    /// Worth at the start of the period.
    pub opening: Decimal,
    /// Worth of the incoming moves of the period.
    pub value_in: Decimal,
    /// Worth of the outgoing moves of the period, as a positive amount.
    pub value_out: Decimal,
    /// Worth at the end of the period.
    pub closing: Decimal,
}

/// One done line of a page, as the hook gets it.
#[derive(Debug, Clone)]
pub struct MoveRef {
    /// The move line (a child of a serial line shares its line's id here).
    pub line_id: i64,
    /// Its stock move.
    pub move_id: i64,
    /// Its lot, when it has one.
    pub lot_id: Option<i64>,
    /// When it was done.
    pub at: DateTime,
    /// Product-unit quantity, positive into the scope and negative out of it.
    pub quantity: Decimal,
}

/// The quantities of one product in the card's scope, for a hook that values a scope by quantity (a
/// card of a warehouse or location). The card fills it only when the scope is not the whole company.
#[derive(Debug, Clone, Default)]
pub struct Flow {
    /// Quantity in the scope at the start of the period.
    pub opening: Decimal,
    /// Quantity in the scope at the end of the period.
    pub closing: Decimal,
    /// Every done line of the period that crosses the scope, in card order.
    pub moves: Vec<MoveRef>,
}

/// One page of one product's rows.
#[derive(Debug, Clone)]
pub struct PageRequest {
    /// Quantity in the scope right before the first row of the page, the lines of `ties_before`
    /// included (the opening quantity on the first page).
    pub quantity_before: Decimal,
    /// The lines of the page, in card order.
    pub moves: Vec<MoveRef>,
    /// The lines of the card that share the first line's time and come before it in card order.
    pub ties_before: Vec<MoveRef>,
    /// Revaluations count from this key (time, line id) on; `None` on the first page: from the start
    /// of the period.
    pub window_start: Option<(DateTime, i64)>,
    /// Revaluations count before this key; `None` on the last page: to the end of the period.
    pub window_end: Option<(DateTime, i64)>,
}

/// A dated row that changes the worth of a product without moving it.
#[derive(Debug, Clone)]
pub struct Revaluation {
    /// When it takes effect.
    pub at: DateTime,
    /// Tells apart rows of one instant and names the row in its line id.
    pub key: i64,
    /// What it adds to the worth (negative when it lowers it).
    pub delta: Decimal,
    /// The name of the row.
    pub label: String,
}

/// What the hook answers for a page.
#[derive(Debug, Clone, Default)]
pub struct PageValues {
    /// The worth of the product before the first row of the page.
    pub before: Decimal,
    /// The worth change of each move of the request, in its order (positive in, negative out).
    pub moves: Vec<Decimal>,
    /// The revaluation rows of the window, in time order.
    pub revaluations: Vec<Revaluation>,
}

/// The values of one call.
pub trait ValueSession: Send + Sync {
    /// The worth of each product at the edges of the period; a product missing from the answer is
    /// worth nothing. `flows` has the scope's quantities of each product when the scope is not the
    /// whole company, and is empty otherwise.
    fn products<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        products: &'a [i64],
        flows: &'a BTreeMap<i64, Flow>,
    ) -> BoxFuture<'a, Result<BTreeMap<i64, ProductValue>>>;

    /// The worth rows of one page of one product.
    fn page<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        product: i64,
        request: &'a PageRequest,
    ) -> BoxFuture<'a, Result<PageValues>>;
}

/// An addon that values the card.
pub trait CardValues: Send + Sync + 'static {
    /// Start a call: `None` when the caller may not see values (the card then shows none), an error
    /// when the scope cannot be valued.
    fn session<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        scope: &'a ValueScope,
    ) -> BoxFuture<'a, Result<Option<Box<dyn ValueSession>>>>;
}

/// One registration, bound to the declaring addon.
#[non_exhaustive]
pub struct ValuesContribution {
    /// The declaring addon.
    pub addon: &'static AddonDescriptor,
    /// The hook.
    pub values: &'static dyn CardValues,
}

impl ValuesContribution {
    /// Bind `values` to `addon`.
    pub const fn new(addon: &'static AddonDescriptor, values: &'static dyn CardValues) -> Self {
        Self { addon, values }
    }
}

/// Every hook linked into the binary.
#[erp_sdk::__private::linkme::distributed_slice]
#[linkme(crate = erp_sdk::__private::linkme)]
pub static VALUES: [ValuesContribution];

/// Register a hook value (a `static` or a constant expression) for the calling crate's addon.
#[macro_export]
#[allow(
    clippy::crate_in_macro_def,
    reason = "`crate::ADDON` names the calling crate's addon: the hook belongs to it"
)]
macro_rules! card_values_declarations {
    ($values:expr) => {
        #[$crate::__linkme::distributed_slice($crate::values::VALUES)]
        #[linkme(crate = $crate::__linkme)]
        static STOCK_CARD_VALUES: $crate::values::ValuesContribution =
            $crate::values::ValuesContribution::new(&crate::ADDON, &$values);
    };
}

/// The hook of an installed addon.
///
/// # Errors
/// `Programming` naming both addons when two installed addons register a hook.
pub fn find(env: &Env) -> Result<Option<&'static dyn CardValues>> {
    let mut found: Option<&ValuesContribution> = None;
    for entry in VALUES.iter() {
        let installed = env
            .registry()
            .addons()
            .iter()
            .any(|a| a.name == entry.addon.name);
        if !installed {
            continue;
        }
        if let Some(first) = found {
            return Err(Error::programming(format!(
                "Stock Card values are registered twice (addons {} and {}).",
                first.addon.name, entry.addon.name
            )));
        }
        found = Some(entry);
    }
    Ok(found.map(|entry| entry.values))
}
