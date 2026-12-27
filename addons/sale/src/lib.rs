// SPDX-License-Identifier: MIT OR Apache-2.0
//! Addon `sale`: quotations and sales orders (`sale.order`) and their lines (`sale.order.line`):
//! the order number, states, lock, addresses, salesperson and team (B2), the lines with
//! their guards, quantities and statuses, and the invoicing policy of products and companies (B3).

erp_sdk::addon!(
    name = "sale",
    exact_only = true,
    depends = [
        "base",
        "web",
        "reporting",
        "sales_team",
        "product",
        "mail",
        "account"
    ]
);

erp_sdk::monthly_table!("sale.order", "date_order");
erp_sdk::monthly_table!("sale.order.line", "date_order");

mod amounts;
pub use amounts::order_day;
mod assistant_skills;
pub mod bundle;
mod consolidation;
mod create_invoice;
mod customer_pricing;
pub mod discount;
pub mod downpayment;
mod invoice_buttons;
pub use invoice_buttons::{counts, flat, readable_links, window};
mod dashboard_billing;
mod invoice_lineage;
pub mod line;
pub mod loyalty;
pub mod margin;
mod numbering;
pub mod order;
pub mod order_ops;
pub mod order_status;
mod partner_product_buttons;
mod portal;
pub mod product;
pub mod report;
pub mod res_groups;
pub mod send;
pub mod settings;
pub mod team_dashboard;
pub mod template;

pub use line::SaleOrderLine;
pub use order::{PLACEHOLDER, ProtectedFields, SEQUENCE_CODE, SaleOrder};
pub use order_ops::LOCK_GROUP;
pub use product::{CompanySale, ProductTemplateSale};
pub use settings::LOCK_CONFIRMED;

erp_sdk::mcp_business_model!(
    "sale.order",
    [
        "id",
        "name",
        "state",
        "date_order",
        "company_id",
        "currency_id",
        "partner_id",
        "amount_untaxed",
        "amount_tax",
        "amount_total"
    ],
    [],
    []
);

erp_sdk::mcp_business_model!(
    "sale.order.line",
    [
        "id",
        "order_id",
        "product_uom_qty",
        "product_uom_id",
        "price_subtotal",
        "currency_id"
    ],
    [],
    [],
    [("product_uom_qty", "product_uom_id")]
);
