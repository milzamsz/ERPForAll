//! Addon `stock` for ERPForAll.
//!
//! Following boundary §4.1 and Decision N8, `stock` manages warehouse topology,
//! quants, moves, pickings, and locations, but carries no valuation tables or fields.
//! Stock valuation belongs to the `stock_account` bridge addon.
//!
//! Installed so far: the topology tables (locations with their policy rows,
//! warehouses, operation types, routes, rules, storage categories, package types, removal
//! strategies and the topology version row), with immutable warehouse/operation-type company
//! ownership, stored location complete names and nearest-warehouse ownership, and a policy row created with each location; the tracking tables of
//! (lots, lot-name scope rows, packages, quants, serial positions), schema only;
//! the operations tables (references, transfers with their move counter
//! vector, moves with their product-unit conversion inputs), schema only; the move line tables of
//! (move lines, serial rows and correction rows on the lines' shared id
//! sequence), schema only;
//! and the replenishment configuration tables (orderpoints, putaway rules), schema only.
//!
//! Behaviour so far: the quant engine ([`quant_engine`]: signed balance changes in
//! key order, availability reads) with the quant model and location quant guards (`quant_guards`).
//! Company stock lookups and company-dependent contact/user preferences are declared by stock.
//! Provisioning remains a separate delivery; reading an empty company does not create topology.
//! Operation types resolve location defaults, configure their own numbering, maintain per-user favorites,
//! reschedule eligible move dates on method changes, and expose authorized basic transfer counts
//! and the overview card built from them.
//! Each transfer's move counter vector and state follow its moves in the statement that changes
//! them ([`move_counters`]). Open move lines take their move's defaults, hold their
//! reservation on their quant key and keep their move's quantity and state (`move_lines`).
//! Transfers check availability and unreserve (`reservation`, probe-then-lock), and
//! are validated in one balance change per call, after which their work is fixed (`done`).

erp_sdk::addon!(
    name = "stock",
    exact_only = true,
    depends = ["product", "barcodes_gs1_nomenclature", "reporting"]
);

mod assistant_skills;
pub mod automatic_transfer;
mod barcode;
pub mod batch;
pub mod bundle;
mod bundle_availability;
pub mod error;
mod features;
mod header_follow;
pub mod inventory_count;
mod link_defaults;
pub mod location;
pub mod lot;
mod migrations;
mod operation_type;
mod operation_type_counters;
mod operation_type_dashboard;
mod operation_type_reservation;
pub mod orderpoint;
pub mod orderpoint_ops;
pub mod package;
mod package_transfer;
pub mod picking;
mod picking_detailed_operations;
pub mod procurement;
pub mod putaway;
pub mod quant;
pub mod reference;
mod report_net;
mod res_company;
mod res_groups;
mod res_partner;
mod res_users;
pub mod route;
mod route_behavior;
mod route_onchange;
pub mod scrap;
mod settings;
mod settings_panel;
pub mod stock_move;
pub mod stock_move_line;
pub mod storage;
pub mod tracking;
pub mod trade_steps;
pub mod warehouse;
mod warehouse_setup;
mod warnings;

pub use batch::{StockPickingBatch, StockPickingBatchResult, StockPickingToBatch};
pub use error::StockError;
pub use inventory_count::StockInventoryAdjustmentNew;
pub use location::{ProductRemoval, StockLocation, StockLocationPolicy};
pub use lot::{StockLot, StockLotNameScope};
pub use orderpoint::StockWarehouseOrderpoint;
pub use package::StockPackage;
pub use picking::StockPicking;
pub use putaway::StockPutawayRule;
pub use quant::{StockQuant, StockSerialPosition};
pub use reference::StockReference;
pub use route::{StockRoute, StockRule, StockTopologyVersion};
pub use route_behavior::{create_generated_warehouse_rule, set_generated_identity};
pub use scrap::StockScrap;
pub use stock_move::StockMove;
pub use stock_move_line::{
    LOGICAL_ID_SEQUENCE, StockMoveLine, StockMoveLineCorrection, StockMoveLineSerial,
};
pub use storage::{StockPackageType, StockStorageCategory, StockStorageCategoryCapacity};
pub use warehouse::{StockPickingType, StockWarehouse};

// The quant engine and its guards: the one write path of `stock.quant` balances,
// the availability reads, and the location usage and archive guards over stock.
pub mod quant_engine;
mod quant_unit;
pub use quant_unit::{QuantRetryExhausted, QuantUnit, run_quant_unit};
pub mod position;
mod position_report;
mod quant_guards;
mod quant_names;
mod quant_scope;
// Engine-owned move and line columns (done time, membership, correction counter), lead ruling L6'.
mod move_guards;
// The transfer's move counter vector and state: statement triggers, root locks and the
// cache notification after a move mutation.
mod move_counter_sql;
pub mod move_counters;
// Open move lines: defaults from the move, reservation per quant key, move quantity and state.
mod move_lines;
pub mod move_relations;
pub mod move_units;

// Reservation of moves from free stock and unreservation (check availability, unreserve).
mod reservation;
mod reservation_scheduler;
pub use reservation_scheduler::job_kinds;

// Make-to-stock confirmation of moves and transfers, and the defaults a move takes from its transfer.
mod confirm;

// Validation of transfers: the done transition of moves and lines, and done work kept fixed.
mod backorder;
mod backorder_choice;
mod done;
mod negative_stock;
/// What a done or cancelled move or transfer may still change; the forms keep every other field
/// read-only in those states.
pub use done::{CANCELLED_PICKING_WRITABLE, DONE_MOVE_WRITABLE, DONE_PICKING_WRITABLE};

// The transfer's own rules: defaults and reference from the operation type, cancel, delete.
mod picking_flow;
mod returns;
mod serial_receipt;
mod smart_buttons;

// Status changes of transfers written by the stock statements, reported for their history.
mod state_history;

pub use quant_engine::{
    QuantBalance, QuantChange, QuantError, QuantFilter, QuantKey, apply_quant_changes,
    apply_quant_changes_in_chunks, available_quantity, gather_quants,
};

/// Required SQL-object expectations for native registry/module composition.
pub mod schema_guards;

erp_sdk::mcp_business_model!(
    "stock.picking",
    [
        "id",
        "name",
        "state",
        "priority",
        "scheduled_date",
        "date_done",
        "company_id",
        "partner_id"
    ],
    [],
    []
);

erp_sdk::mcp_business_model!(
    "stock.move",
    ["id", "reference", "state", "company_id"],
    [],
    []
);
