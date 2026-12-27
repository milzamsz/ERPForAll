//! `res.currency.rate`: dated exchange rates per currency and company (H41).
//!
//! Rates live on the root company of a branch hierarchy, or on no company at all (a rate shared
//! by every company).
//! The lookup that reads these rows is [`crate::money::RateBook`]; this file
//! only declares the table.

use erp_sdk::ValueMap;
use erp_sdk::prelude::*;

use crate::money::{company_chain, flush_named, rate_type_id_by_code};
use crate::res_currency_rate_type::SPOT_RATE_TYPE;

/// `res.currency.rate`.
#[model(
    name = "res.currency.rate",
    description = "Currency Rate",
    company_access = direct(field = "company_id", branch = "ancestor", empty = "allow"),
    order = "name desc, id",
    constraints = [(
        "_currency_rate_check",
        "CHECK (rate>0)",
        "The currency rate must be strictly positive."
    )],
    keys = [key(
        name = "_unique_name_per_day",
        fields = ["currency_id", "company_id", "rate_type_id", "name"],
        message = "Only one currency rate per day allowed!"
    )],
)]
pub struct ResCurrencyRate {
    #[field(date, required = true, index = true)]
    pub name: Option<Date>,
    /// Units of this currency per unit of the company's reference currency, exact and unrounded
    /// (`numeric`, no digits cap: `digits = 0`).
    #[field(float, digits = 0, required = true)]
    pub rate: Decimal,
    /// The same rate the other way round: units of the company's reference currency for one unit
    /// of this currency, as official rates are published.
    #[field(
        float,
        digits = 0,
        compute = "_compute_inverse_rate",
        inverse = "_inverse_inverse_rate",
        string = "Company Currency per Unit"
    )]
    pub inverse_rate: Decimal,
    /// The currency the rate belongs to.
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    pub currency_id: Option<RecId>,
    /// Root company the rate applies to; empty for a rate shared by all companies.
    #[field(many2one, comodel = "res.company", ondelete = "cascade")]
    pub company_id: Option<RecId>,
    /// The series this rate belongs to (`res.currency.rate.type`); a rate created without a type
    /// is a `spot` rate. A type that still has rates cannot be deleted.
    #[field(
        many2one,
        comodel = "res.currency.rate.type",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub rate_type_id: Option<RecId>,
}

/// The web client refuses a record with a number that JavaScript cannot hold, which is one with more
/// significant digits than this.
const RATE_DIGITS: u32 = 15;

/// `reference / rate`: what one unit costs. One digit less than a rate can have removes the noise of a
/// rate without a finite inverse, so an entered value comes back the same.
pub(crate) fn unit_price(rate: Decimal, reference: Decimal) -> Option<Decimal> {
    quotient(reference, rate, RATE_DIGITS - 1)
}

fn quotient(a: Decimal, b: Decimal, digits: u32) -> Option<Decimal> {
    a.checked_div(b)
        .and_then(|value| value.round_sf(digits))
        .map(|value| value.normalize())
}

/// One over `rate` for display; zero for a rate that is not entered yet.
fn shown_inverse(rate: Decimal) -> Decimal {
    unit_price(rate, Decimal::ONE).unwrap_or_default()
}

/// The rate to store for an entered inverse.
fn rate_from_inverse(inverse: Decimal) -> Result<Decimal> {
    if inverse <= Decimal::ZERO {
        return Err(Error::validation(
            "The currency rate must be strictly positive.",
        ));
    }
    quotient(Decimal::ONE, inverse, RATE_DIGITS)
        .filter(|rate| shown_inverse(*rate) == inverse)
        .ok_or_else(|| {
            Error::validation(format!(
                "The rate {inverse} has too many digits. Enter at most {} digits.",
                RATE_DIGITS - 1
            ))
        })
}

#[methods(ResCurrencyRate, addon = "base")]
impl ResCurrencyRate {
    #[compute(depends = ["rate"])]
    fn _compute_inverse_rate(batch: &mut Batch<'_, ResCurrencyRate>) -> Result<()> {
        for i in batch.indices() {
            let rate = batch.get(i, ResCurrencyRate::RATE)?;
            batch.set(i, ResCurrencyRate::INVERSE_RATE, shown_inverse(rate))?;
        }
        Ok(())
    }

    /// `rate` is what is stored: an inverse that only repeats it changes nothing.
    #[method]
    async fn _inverse_inverse_rate(
        this: &RecordSet<ResCurrencyRate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for record in this.iter() {
            let entered = record.get(tx, ResCurrencyRate::INVERSE_RATE).await?;
            if shown_inverse(record.get(tx, ResCurrencyRate::RATE).await?) != entered {
                record
                    .set(tx, ResCurrencyRate::RATE, rate_from_inverse(entered)?)
                    .await?;
            }
        }
        Ok(())
    }

    #[onchange("inverse_rate")]
    async fn _onchange_inverse_rate(
        this: &RecordSet<ResCurrencyRate>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let entered = this.get(tx, ResCurrencyRate::INVERSE_RATE).await?;
        if entered > Decimal::ZERO {
            this.set(tx, ResCurrencyRate::RATE, rate_from_inverse(entered)?)
                .await?;
        }
        Ok(OnchangeResult::none())
    }

    /// `rate` is required, so a rate entered the other way round is turned before the insert.
    #[method(override)]
    async fn create(
        this: &RecordSet<ResCurrencyRate>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if !vals.contains("rate")
                && let Some(Cell::Decimal(entered)) = vals.get("inverse_rate")
            {
                let rate = rate_from_inverse(*entered)?;
                vals.insert("rate".into(), Cell::Decimal(rate));
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[constrains("company_id")]
    async fn _check_company_id(
        this: &RecordSet<ResCurrencyRate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let mut ids: Vec<i64> = Vec::new();
        for value in this.as_records().values(tx, "company_id").await? {
            match value {
                Value::Int(id) => ids.push(id),
                Value::False | Value::Bool(false) => {}
                other => {
                    return Err(Error::invariant(format!(
                        "res.currency.rate.company_id read as {other:?}"
                    )));
                }
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        flush_named(tx, "res.company").await?;
        let rows = tx
            .query(
                "SELECT id FROM res_company WHERE id = ANY($1::int8[]) AND parent_id IS NOT NULL LIMIT 1",
                &[&ids],
            )
            .await?;
        if rows.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(
                "Currency rates should only be created for main companies",
            ))
        }
    }

    /// A new rate is a
    /// `spot` rate unless it names a type; a database without the seeded `spot` type is an error,
    /// never a rate of no type.
    #[method(override)]
    async fn default_get(
        this: &RecordSet<ResCurrencyRate>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let wants_company = names.iter().any(|n| n == "company_id");
        let wants_type = names.iter().any(|n| n == "rate_type_id");
        let mut out = sup.call(tx, this.as_records(), (names,)).await?;
        if wants_company
            && !out.contains_key("company_id")
            && let Some(current) = this.env().company_id()?
        {
            let chain = company_chain(tx, current).await?;
            out.insert("company_id".to_owned(), Value::Int(chain.root_id()));
        }
        if wants_type && !out.contains_key("rate_type_id") {
            out.insert(
                "rate_type_id".to_owned(),
                Value::Int(rate_type_id_by_code(tx, SPOT_RATE_TYPE).await?),
            );
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// JavaScript reads a number as a double, and the web client refuses one that changes by that.
    fn survives(value: Decimal) -> bool {
        value
            .to_string()
            .parse::<f64>()
            .unwrap()
            .to_string()
            .parse()
            == Ok(value)
    }

    #[test]
    fn an_entered_inverse_comes_back_and_the_client_can_hold_both_numbers() {
        for text in [
            "16100",
            "16314.27",
            "17853",
            "0.92",
            "1.3",
            "18522.75",
            "0.0000619",
        ] {
            let entered: Decimal = text.parse().unwrap();
            let rate = rate_from_inverse(entered).unwrap();
            assert!(survives(rate), "{text}: {rate}");
            assert_eq!(shown_inverse(rate), entered);
        }
        for text in ["0.88", "0.00006", "3", "7", "16000.000333"] {
            let shown = shown_inverse(text.parse().unwrap());
            assert!(survives(shown), "{text}: {shown}");
        }
        assert_eq!(shown_inverse(Decimal::ZERO), Decimal::ZERO);
    }
}
