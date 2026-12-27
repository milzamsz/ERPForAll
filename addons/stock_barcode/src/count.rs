// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

use crate::db_err;

/// A count describes one balance, including who owns it and which physical container holds it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CountScope {
    pub package: Option<i64>,
    pub owner: Option<i64>,
    pub exact: bool,
}

impl CountScope {
    fn reject_missing_dimensions(self, packaged: bool, consigned: bool) -> Result<()> {
        if !self.exact
            && ((self.package.is_none() && packaged) || (self.owner.is_none() && consigned))
        {
            return Err(Error::user(
                "This stock has a pallet or consignment owner. Select the pallet and owner before counting. To count loose or company-owned units, explicitly confirm the selected scope. Cancel and rescan an older count if its scans lack these details.",
            ));
        }
        Ok(())
    }

    pub async fn validate(
        self,
        tx: &mut Transaction,
        company: i64,
        location: i64,
        product: i64,
        lot_name: Option<&str>,
    ) -> Result<()> {
        let row = tx.query(
            "SELECT EXISTS(SELECT 1 FROM stock_location WHERE id=$2 AND active AND usage='internal' AND (company_id IS NULL OR company_id=$1)),
                    COALESCE(bool_or(q.package_id IS NOT NULL),false), COALESCE(bool_or(q.owner_id IS NOT NULL),false)
               FROM stock_quant q LEFT JOIN stock_lot lot ON lot.id=q.lot_id
              WHERE q.company_id=$1 AND q.location_id=$2 AND q.product_id=$3
                AND q.quantity <> 0 AND lot.name IS NOT DISTINCT FROM $4
                AND ($5::bigint IS NULL OR q.package_id=$5)
                AND ($6::bigint IS NULL OR q.owner_id=$6)",
            &[&company, &location, &product, &lot_name, &self.package, &self.owner],
        ).await?;
        let row = row
            .first()
            .ok_or_else(|| Error::invariant("Missing count scope."))?;
        if !row.try_get::<_, bool>(0).map_err(db_err)? {
            return Err(Error::user(
                "Choose an active internal location of this company before counting.",
            ));
        }
        self.reject_missing_dimensions(
            row.try_get(1).map_err(db_err)?,
            row.try_get(2).map_err(db_err)?,
        )
    }

    /// What is on hand in exactly this balance.
    pub async fn on_hand(
        self,
        tx: &mut Transaction,
        company: i64,
        location: i64,
        product: i64,
        lot_name: Option<&str>,
    ) -> Result<Decimal> {
        let row = tx
            .query(
                "SELECT COALESCE(SUM(q.quantity),0)
                   FROM stock_quant q LEFT JOIN stock_lot lot ON lot.id=q.lot_id
                  WHERE q.company_id=$1 AND q.location_id=$2 AND q.product_id=$3
                    AND lot.name IS NOT DISTINCT FROM $4
                    AND q.package_id IS NOT DISTINCT FROM $5 AND q.owner_id IS NOT DISTINCT FROM $6",
                &[&company, &location, &product, &lot_name, &self.package, &self.owner],
            )
            .await?;
        row.first()
            .ok_or_else(|| Error::invariant("Missing counted balance."))?
            .try_get(0)
            .map_err(db_err)
    }

    pub fn add_to(self, vals: &mut RawVals) {
        if let Some(id) = self.package {
            vals.insert("package_id".into(), Cell::Id(id));
        }
        if let Some(id) = self.owner {
            vals.insert("owner_id".into(), Cell::Id(id));
        }
    }
}

pub(super) fn validate_tracking(
    tracking: &str,
    lot: Option<&str>,
    quantity: Decimal,
) -> Result<()> {
    match tracking {
        "lot" | "serial" if lot.is_none_or(|name| name.trim().is_empty()) => Err(Error::user(
            "Scan the product with its lot or serial number.",
        )),
        "serial" if quantity != Decimal::ONE => Err(Error::user(
            "Scan each serial number exactly once, as one unit.",
        )),
        "none" if lot.is_some() => Err(Error::user(
            "This product does not use lot or serial numbers.",
        )),
        "lot" | "serial" | "none" => Ok(()),
        _ => Err(Error::validation(
            "Unknown tracking policy on the scanned product.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unscoped_counts_require_confirmation_when_other_dimensions_hold_stock() {
        let automatic = CountScope::default();
        assert!(automatic.reject_missing_dimensions(true, false).is_err());
        assert!(automatic.reject_missing_dimensions(false, true).is_err());
        assert!(automatic.reject_missing_dimensions(false, false).is_ok());
        let pallet = CountScope {
            package: Some(7),
            ..automatic
        };
        assert!(pallet.reject_missing_dimensions(true, true).is_err());
        assert!(pallet.reject_missing_dimensions(true, false).is_ok());
        assert!(
            CountScope {
                exact: true,
                ..automatic
            }
            .reject_missing_dimensions(true, true)
            .is_ok()
        );
        let specific = CountScope {
            owner: Some(29),
            ..pallet
        };
        let mut vals = RawVals::new();
        specific.add_to(&mut vals);
        assert_eq!(vals.get("package_id"), Some(&Cell::Id(7)));
        assert_eq!(vals.get("owner_id"), Some(&Cell::Id(29)));
    }

    #[test]
    fn serial_count_requires_one_identified_unit_and_lots_allow_multiple() {
        assert!(validate_tracking("serial", None, Decimal::ONE).is_err());
        assert!(validate_tracking("serial", Some("A"), Decimal::from(2)).is_err());
        assert!(validate_tracking("serial", Some("A"), Decimal::ONE).is_ok());
        assert!(validate_tracking("lot", Some("A"), Decimal::from(2)).is_ok());
        assert!(validate_tracking("lot", Some(" "), Decimal::ONE).is_err());
        assert!(validate_tracking("none", Some("A"), Decimal::ONE).is_err());
    }
}
