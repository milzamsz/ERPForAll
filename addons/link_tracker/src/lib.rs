// SPDX-License-Identifier: MIT OR Apache-2.0
//! Short links resolve only a stored destination approved by a company campaign operator.
use erp_sdk::Url;
use erp_sdk::prelude::*;

erp_sdk::addon!(name = "link_tracker", depends = ["base", "utm", "web"]);
erp_sdk::model_ref!(Attribution = "utm.mixin");

#[model(name="link.tracker",description="Tracked Link",inherit=[Attribution],order="id desc",
company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_code","UNIQUE(code)","Each short link needs its own code.")])]
pub struct TrackedLink {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        index,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(char, required, string = "Destination URL")]
    pub destination: Option<Arc<str>>,
    #[field(char, readonly, copy = false, string = "Short code")]
    pub code: Option<Arc<str>>,
    #[field(char, compute = "_short_url", string = "Short URL")]
    pub short_url: Option<Arc<str>>,
    #[field(integer, readonly, copy = false, string = "Clicks")]
    pub click_count: i32,
    #[field(boolean, default = true)]
    pub active: bool,
}

pub fn destination(value: &str) -> Result<Url> {
    let bad = || {
        Error::validation(
            "Enter an absolute HTTP or HTTPS destination without credentials or control characters.",
        )
    };
    let url = Url::parse(value).map_err(|_| bad())?;
    if value.len() > 4096
        || value.trim() != value
        || value.chars().any(char::is_control)
        || value.contains('\\')
        || !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(bad());
    }
    Ok(url)
}

/// Canonical public origin of the current serving generation.
pub use erp_sdk::PublicOrigin as MailingOrigin;

pub fn origin(tx: &Transaction) -> Result<String> {
    let base = tx.env().generation_attachment::<MailingOrigin>()?;
    let url = destination(&base.0)?;
    if url.scheme() != "https"
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::validation(
            "Set server.public_origin to a public HTTPS origin for campaign links.",
        ));
    }
    Ok(url.origin().ascii_serialization())
}

pub fn random_code() -> Result<String> {
    erp_sdk::auth::random_uuid_text()
        .map(|s| s.replace('-', ""))
        .map_err(|_| Error::internal("Could not allocate a tracking code."))
}

fn protected(vals: &RawVals) -> bool {
    vals.contains("code") || vals.contains("click_count")
}

#[methods(TrackedLink, addon = "link_tracker")]
impl TrackedLink {
    #[method(override)]
    async fn create(
        this: &RecordSet<TrackedLink>,
        tx: &mut Transaction,
        mut values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for row in &mut values {
            if protected(row) {
                return Err(Error::access(
                    "The tracker assigns codes and counts clicks.",
                ));
            }
            row.insert("code".into(), Cell::Str(random_code()?.into()));
            if !row.contains("company_id")
                && let Some(company) = this.env().company_id()?
            {
                row.insert("company_id".into(), Cell::Id(company));
            }
        }
        sup.call(
            tx,
            &this
                .as_records()
                .with_env(this.env().without_default_overrides()),
            (values,),
        )
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<TrackedLink>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if protected(&vals) || vals.contains("company_id") {
            return Err(Error::access(
                "A tracked link keeps its company, code and recorded clicks.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn upsert(
        _this: &RecordSet<TrackedLink>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::validation(
            "Create or edit tracked links individually.",
        ))
    }
    #[compute(depends=["code"])]
    async fn _short_url(
        this: &RecordSet<TrackedLink>,
        tx: &mut Transaction,
        out: &mut Assign<'_, TrackedLink>,
    ) -> Result<()> {
        let base = origin(tx)?;
        for (index, code) in this
            .mapped(tx, TrackedLink::CODE)
            .await?
            .into_iter()
            .enumerate()
        {
            out.set(
                index,
                TrackedLink::SHORT_URL,
                code.map(|s| Arc::<str>::from(format!("{base}/erp/mailing/l/{s}"))),
            )?;
        }
        Ok(())
    }
    #[constrains("destination")]
    async fn _destination(this: &RecordSet<TrackedLink>, tx: &mut Transaction) -> Result<()> {
        for row in this.as_records().iter() {
            let Cell::Str(value) = row.cell(tx, "destination").await? else {
                return Err(Error::validation("Enter a destination URL."));
            };
            destination(&value)?;
        }
        Ok(())
    }
}

/// Called only after resolving an opaque link or per-recipient click capability.
pub async fn follow(tx: &mut Transaction, code: &str) -> Result<Option<String>> {
    follow_with_tags(tx, code, [None, None, None]).await
}

/// A label on the link replaces the one in its address. The campaign's label is added when neither
/// has one.
pub async fn follow_with_tags(
    tx: &mut Transaction,
    code: &str,
    fallback: [Option<String>; 3],
) -> Result<Option<String>> {
    let rows=tx.query("UPDATE link_tracker t SET click_count=COALESCE(click_count,0)+1 WHERE active AND code=$1
        RETURNING destination::text,(SELECT name::text FROM utm_source WHERE id=t.source_id),(SELECT name::text FROM utm_medium WHERE id=t.medium_id),(SELECT name::text FROM utm_campaign WHERE id=t.campaign_id)",&[&code]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let value: String = row
        .try_get(0)
        .map_err(|_| Error::invariant("Invalid tracked destination."))?;
    let mut url = destination(&value)?;
    for ((index, key), fallback) in [(1, "utm_source"), (2, "utm_medium"), (3, "utm_campaign")]
        .into_iter()
        .zip(fallback)
    {
        let tag: Option<String> = row
            .try_get(index)
            .map_err(|_| Error::invariant("Invalid attribution tag."))?;
        let fallback = fallback.filter(|_| !url.query_pairs().any(|(k, _)| k == key));
        if let Some(tag) = tag.or(fallback) {
            let keep: Vec<_> = url
                .query_pairs()
                .filter(|(k, _)| k != key)
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            url.query_pairs_mut()
                .clear()
                .extend_pairs(keep)
                .append_pair(key, &tag);
        }
    }
    Ok(Some(url.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_stored_web_destinations_can_be_followed() {
        for invalid in [
            "//elsewhere",
            "javascript:example",
            "https://name:pass@example.invalid/",
            "https://example.invalid/\r\n",
            "https:\\\\example.invalid",
        ] {
            assert!(destination(invalid).is_err());
        }
        assert!(destination("https://erpforall.example.id/event?r=1").is_ok());
    }
}
