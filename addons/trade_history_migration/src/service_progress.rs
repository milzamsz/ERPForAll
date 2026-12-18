// SPDX-License-Identifier: MIT OR Apache-2.0
//! An issued cumulative service receipt can advance independently of the original order.
//! The ledger of changes preserves the original receipt and the preimage of each advance.
use super::*;

#[model(name="trade.service.receipt.change", description="Original Service Receipt Advance",
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_source","UNIQUE (line_id, name)","This source receipt was already applied."),
        ("_previous","UNIQUE (line_id, previous_digest)","This receipt version already has a successor.")])]
struct ServiceReceiptChange {
    #[field(char, required = true)]
    name: Option<Arc<str>>,
    #[field(char, required = true)]
    previous_digest: Option<Arc<str>>,
    #[field(datetime, required = true)]
    source_updated_at: Option<DateTime>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "trade.history.receipt",
        required = true,
        index = true,
        ondelete = "restrict"
    )]
    receipt_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order.line",
        required = true,
        index = true,
        ondelete = "restrict"
    )]
    line_id: Option<RecId>,
    #[field(float, required = true, digits = "Product Unit")]
    previous_quantity: Decimal,
    #[field(float, required = true, digits = "Product Unit")]
    received_quantity: Decimal,
}

fn digest<'a>(data: &'a ValueMap, key: &str) -> Result<&'a str> {
    let value = text(data, key)?;
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::validation(
            "Supply a lowercase SHA-256 of the original service receipt evidence.",
        ));
    }
    Ok(value)
}

pub(super) async fn advance(
    tx: &mut Transaction,
    receipts: &Records,
    data: &ValueMap,
) -> Result<i64> {
    let env = receipts.env();
    let company = integer(data, "company_id")?;
    if env.company_id()? != Some(company) {
        return Err(Error::access(
            "Select the original purchase company's books.",
        ));
    }
    let receipt_id = integer(data, "receipt_id")?;
    let line_ref = text(data, "line_ref")?;
    let order_ref = text(data, "order_ref")?;
    let previous = digest(data, "previous_digest")?;
    let hash = digest(data, "source_digest")?;
    let at = timestamp(data, "source_updated_at")?;
    let qty = |key| {
        Decimal::from_str(text(data, key)?)
            .map_err(|_| Error::validation("A service receipt requires exact decimal quantities."))
    };
    let before = qty("previous_quantity")?;
    let after = qty("received_quantity")?;
    if before < Decimal::ZERO || after <= before || previous == hash {
        return Err(Error::validation(
            "A subsequent service receipt must increase its original quantity.",
        ));
    }
    // Exported historical lines can have generated aliases. In both cases the live
    // external ID, its model and the membership of the receipted PO must agree.
    let (header_module, header_name) = match order_ref.strip_prefix("__export__.") {
        Some(name) if !name.is_empty() => ("__export__", name),
        _ => ("__import__", originals::alias(order_ref)?),
    };
    let (module, line_name) = line_ref
        .split_once('.')
        .filter(|(ns, name)| matches!(*ns, "__import__" | "__export__") && !name.is_empty())
        .ok_or_else(|| Error::validation("Supply the original purchase line's external ID."))?;
    let records = tx
        .query(
            "SELECT h.res_id::bigint, l.res_id::bigint FROM ir_model_data h, ir_model_data l
         WHERE h.module=$1 AND h.name=$2 AND h.model='purchase.order'
           AND l.module=$3 AND l.name=$4 AND l.model='purchase.order.line' FOR SHARE OF h,l",
            &[&header_module, &header_name, &module, &line_name],
        )
        .await?;
    let [bound] = records.as_slice() else {
        return Err(Error::validation(
            "The original purchase order and line must both resolve uniquely.",
        ));
    };
    let oid: i64 = bound.get(0);
    let lid: i64 = bound.get(1);
    let order = env.records("purchase.order")?.browse([oid])?;
    let line = env.records("purchase.order.line")?.browse([lid])?;
    let receipt = receipts.browse([receipt_id])?;
    for (r, op) in [
        (&order, Operation::Write),
        (&line, Operation::Write),
        (&receipt, Operation::Read),
    ] {
        r.check_access(tx, op).await?;
        r.lock_for_update(tx, false).await?;
    }
    if header_module == "__export__" {
        require_single_purchase_alias(tx, oid).await?;
    }
    if env
        .registry()
        .model("purchase.stock.receipt.link")
        .is_some()
    {
        let physical = tx.query(
            "SELECT 1 FROM purchase_stock_receipt_link WHERE order_id=$1
             UNION ALL SELECT 1 FROM purchase_stock_receipt_move_link WHERE purchase_line_id=$2 LIMIT 1",
            &[&oid, &lid],
        ).await?;
        if !physical.is_empty() {
            return Err(Error::validation(
                "Physical receipts require their original stock documents.",
            ));
        }
    }
    if receipt.cell(tx, "name").await? != Cell::Str(order_ref.into())
        || receipt.cell(tx, "company_id").await? != Cell::Id(company)
        || receipt.cell(tx, "order_model").await? != Cell::Str("purchase.order".into())
        || receipt.cell(tx, "order_record_id").await? != Cell::Id(oid)
        || receipt.cell(tx, "source_state").await? != Cell::Str("purchase".into())
        || order.cell(tx, "company_id").await? != Cell::Id(company)
        || order.cell(tx, "state").await? != Cell::Str("purchase".into())
        || !matches!(order.cell(tx, "date_approve").await?, Cell::DateTime(approved) if approved <= at)
        || order.cell(tx, "locked").await? == Cell::Bool(true)
        || line.cell(tx, "order_id").await? != Cell::Id(oid)
        || line.cell(tx, "company_id").await? != Cell::Id(company)
        || line.cell(tx, "qty_received_method").await? != Cell::Str("manual".into())
        || line
            .related(tx, "product_id")
            .await?
            .cell(tx, "type")
            .await?
            != Cell::Str("service".into())
        || !matches!(line.cell(tx, "product_qty").await?, Cell::Decimal(ordered) if after <= ordered)
    {
        return Err(Error::validation(
            "The original approved order, service line or ordered quantity differs.",
        ));
    }
    let changes = tx.query("SELECT id::bigint,name,previous_digest,source_updated_at,previous_quantity,received_quantity FROM trade_service_receipt_change WHERE receipt_id=$1 AND line_id=$2 ORDER BY id", &[&receipt_id,&lid]).await?;
    let current = line.cell(tx, "qty_received").await?;
    if let Some(last) = changes.last()
        && current != Cell::Decimal(last.get(5))
    {
        return Err(Error::validation(
            "The native service quantity differs from its last issued receipt.",
        ));
    }
    if let Some(prior) = changes.iter().find(|r| r.get::<_, String>(1) == hash) {
        if prior.get::<_, String>(2) == previous
            && prior.get::<_, DateTime>(3) == at
            && prior.get::<_, Decimal>(4) == before
            && prior.get::<_, Decimal>(5) == after
        {
            return Ok(prior.get(0));
        }
        return Err(Error::validation(
            "This source receipt was already applied with different evidence.",
        ));
    }
    let expected_digest = match changes.last() {
        Some(last) if last.get::<_, DateTime>(3) < at => Cell::Str(last.get::<_, String>(1).into()),
        Some(_) => {
            return Err(Error::validation(
                "The new service receipt must be later than its predecessor.",
            ));
        }
        None => receipt.cell(tx, "source_digest").await?,
    };
    if current != Cell::Decimal(before) || expected_digest != Cell::Str(previous.into()) {
        return Err(Error::validation(
            "The preceding receipt digest or received quantity differs.",
        ));
    }
    line.write_base(
        tx,
        RawVals::new().set_cell("qty_received", Cell::Decimal(after)),
    )
    .await?;
    env.sudo(true)
        .records("trade.service.receipt.change")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(hash.into()))
                    .set_cell("previous_digest", Cell::Str(previous.into()))
                    .set_cell("source_updated_at", Cell::DateTime(at))
                    .set_cell("receipt_id", Cell::Id(receipt_id))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("line_id", Cell::Id(lid))
                    .set_cell("previous_quantity", Cell::Decimal(before))
                    .set_cell("received_quantity", Cell::Decimal(after)),
            ],
        )
        .await?
        .ensure_one()?
        .int()
}
