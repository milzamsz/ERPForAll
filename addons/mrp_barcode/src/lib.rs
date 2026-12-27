// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::{prelude::*, serde_json::json};

erp_sdk::addon!(
    name = "mrp_barcode",
    exact_only = true,
    depends = ["base", "mrp", "stock_barcode"]
);
erp_sdk::model_ref!(Production = "mrp.production");

#[model(name="mrp.barcode.scan",description="Production scan",rec_name="barcode",order="id desc",
    company_access=direct(field="company_id",branch="exact",empty="deny",parent="production_id"))]
struct Scan {
    #[field(char, required, string = "Barcode")]
    barcode: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mrp.production",
        required,
        ondelete = "restrict",
        index = true
    )]
    production_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "production_id.company_id",
        store = true,
        readonly = true
    )]
    company_id: Option<RecId>,
    #[field(selection,selection=[("consume","Issue component"),("produce","Receive output")],required,default="consume")]
    kind: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mrp.material",
        string = "Order line (when ambiguous)"
    )]
    material_id: Option<RecId>,
}

fn db(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the manufacturing scan.").with_source(e)
}

const MATERIALS:&str = "
SELECT m.id,m.product_id FROM mrp_material m
JOIN product_product p ON p.id=m.product_id JOIN product_template t ON t.id=p.product_tmpl_id
WHERE m.production_id=$1 AND (($2='consume' AND m.role='component') OR ($2='produce' AND m.role IN ('primary','co_product','by_product','intermediate')))
AND ($3::bigint IS NULL OR m.id=$3) AND p.active AND (t.company_id IS NULL OR t.company_id=$4)
AND (lower(p.barcode)=ANY($5) OR lower(p.default_code)=ANY($5) OR lower(t.barcode)=ANY($5) OR lower(t.default_code)=ANY($5)) ORDER BY m.id LIMIT 2";

fn one_match<'a, T>(
    items: &'a [T],
    missing: &'static str,
    ambiguous: &'static str,
) -> Result<&'a T> {
    match items {
        [one] => Ok(one),
        [] => Err(Error::user(missing)),
        _ => Err(Error::user(ambiguous)),
    }
}

#[extend(Production, addon = "mrp_barcode")]
struct ProductionScan {}
#[methods(Production, addon = "mrp_barcode")]
impl ProductionScan {
    #[method]
    #[rpc(effect=read)]
    async fn action_mrp_scan(this: &RecordSet<Production>, tx: &mut Transaction) -> Result<Value> {
        let rec = this.ensure_one()?.as_records();
        rec.check_access(tx, erp_sdk::Operation::Read).await?;
        rec.env()
            .records("mrp.event")?
            .check_access(tx, erp_sdk::Operation::Create)
            .await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Scan production","res_model":"mrp.barcode.scan","views":[[false,"form"]],"target":"new","context":{"default_production_id":rec.int()?}}),
        )))
    }
    #[method]
    #[rpc(effect=write)]
    async fn record_barcode(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        event_key: String,
        kind: String,
        barcode: String,
        material_id: Option<i64>,
    ) -> Result<i64> {
        let rec = this.ensure_one()?.as_records();
        rec.check_access(tx, erp_sdk::Operation::Read).await?;
        rec.env()
            .records("mrp.event")?
            .check_access(tx, erp_sdk::Operation::Create)
            .await?;
        if !matches!(kind.as_str(), "consume" | "produce") {
            return Err(Error::validation("Choose a receipt or component issue."));
        }
        let (keys, lot, qty): (Vec<String>, Option<String>, Decimal) = this
            .env()
            .records("stock.barcode.session")?
            .call(tx, "_decode_stock_scan", (barcode,))
            .await?;
        let company = rec.related(tx, "company_id").await?.int()?;
        tx.flush().await?;
        let lines = tx
            .query(
                MATERIALS,
                &[&rec.int()?, &kind, &material_id, &company, &keys],
            )
            .await?;
        let line = one_match(
            &lines,
            "The barcode does not identify a material on this order.",
            "The barcode matches several order lines. Select the line to scan.",
        )?;
        let material: i64 = line.try_get(0).map_err(db)?;
        let product: i64 = line.try_get(1).map_err(db)?;
        let lot_id = if let Some(lot) = lot {
            let lots=tx.query("SELECT id FROM stock_lot WHERE product_id=$1 AND name=$2 AND (company_id IS NULL OR company_id=$3) ORDER BY id LIMIT 2",&[&product,&lot,&company]).await?;
            let id:i64=one_match(&lots,"Register this lot for the product before scanning.","This lot name matches multiple records. Use the production event form to select the lot.")?.try_get(0).map_err(db)?;
            this.env()
                .records("stock.lot")?
                .browse([id])?
                .check_access(tx, erp_sdk::Operation::Read)
                .await?;
            Some(id)
        } else {
            None
        };
        rec.call(
            tx,
            "record_event",
            (event_key, kind, material, qty.to_string(), lot_id),
        )
        .await
    }
}

#[methods(Scan, addon = "mrp_barcode")]
impl Scan {
    #[method]
    #[rpc(effect=write)]
    async fn action_process(this: &RecordSet<Scan>, tx: &mut Transaction) -> Result<Value> {
        let rec = this.ensure_one()?.as_records();
        rec.check_access(tx, erp_sdk::Operation::Read).await?;
        let order = rec.related(tx, "production_id").await?;
        let material = rec.related(tx, "material_id").await?.ids().first().copied();
        let text = |v: Cell| match v {
            Cell::Str(s) => Ok(s.to_string()),
            _ => Err(Error::user(
                "Save the scan with its barcode and movement type.",
            )),
        };
        let raw = text(rec.cell(tx, "barcode").await?)?;
        let kind = text(rec.cell(tx, "kind").await?)?;
        let id: i64 = order
            .call(
                tx,
                "record_barcode",
                (format!("scan-{}", rec.int()?), kind, raw, material),
            )
            .await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Production event","res_model":"mrp.event","res_id":id,"views":[[false,"form"]],"target":"current"}),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambiguous_scans_require_a_specific_order_line() {
        assert!(one_match(&[1, 2], "missing", "ambiguous").is_err());
        assert!(one_match::<i32>(&[], "missing", "ambiguous").is_err());
        assert_eq!(*one_match(&[5], "missing", "ambiguous").unwrap(), 5);
    }
}
