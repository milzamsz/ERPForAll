// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_link_tracker::random_code;
use erp_addon_mail::outgoing::Prepared;
use std::collections::BTreeMap;

#[model(name="mailing.trace",description="Campaign Delivery",inherit=[Thread],company_access=parent(edge="mailing_id"),
constraints=[("_one","UNIQUE(mailing_id,contact_id)","A campaign can queue one email per contact."),
("_open","UNIQUE(open_code)","Open codes must be unique."),("_click","UNIQUE(click_code)","Click codes must be unique."),
("_optout","UNIQUE(unsubscribe_hash)","Unsubscribe codes must be unique.")])]
pub struct Trace {
    #[field(
        many2one,
        comodel = "mailing.mailing",
        required,
        index,
        ondelete = "restrict"
    )]
    pub mailing_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mailing.contact",
        required,
        index,
        ondelete = "restrict"
    )]
    pub contact_id: Option<RecId>,
    #[field(char, readonly, groups = ".")]
    pub open_code: Option<Arc<str>>,
    #[field(char, readonly, groups = ".")]
    pub click_code: Option<Arc<str>>,
    #[field(char, readonly, groups = ".")]
    pub unsubscribe_hash: Option<Arc<str>>,
    #[field(selection,selection=[("pending","Pending"),("sending","Submitting to relay"),("accepted","Accepted by relay"),("failed","Failed"),("uncertain","Outcome uncertain")],compute="_delivery",string="Delivery status")]
    pub delivery_state: Option<Arc<str>>,
    #[field(char, compute = "_delivery", string = "Delivery problem")]
    pub delivery_error: Option<Arc<str>>,
    #[field(datetime, readonly)]
    pub sent_at: Option<DateTime>,
    #[field(datetime, readonly)]
    pub opened_at: Option<DateTime>,
    #[field(datetime, readonly)]
    pub clicked_at: Option<DateTime>,
    #[field(datetime, readonly)]
    pub unsubscribed_at: Option<DateTime>,
    #[field(integer, readonly)]
    pub open_count: i32,
    #[field(integer, readonly)]
    pub click_count: i32,
}

pub use erp_addon_link_tracker::{MailingOrigin, origin};

pub(crate) struct Issued {
    pub(crate) id: i64,
    pub(crate) click: Option<String>,
    pub(crate) unsubscribe: String,
}

pub(crate) async fn issue(
    tx: &mut Transaction,
    mailing: i64,
    contact: i64,
    email: &str,
    origin: &str,
    track: bool,
) -> Result<Option<Issued>> {
    let open = random_code()?;
    let click = random_code()?;
    let unsubscribe = random_code()?;
    let uid = tx.env().uid();
    let rows=tx.query("INSERT INTO mailing_trace(mailing_id,contact_id,open_code,click_code,unsubscribe_hash,open_count,click_count,create_uid,write_uid,create_date,write_date)
        SELECT m.id,c.id,$4,$5,encode(sha256(convert_to($6,'UTF8')),'hex'),0,0,$7,$7,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
        FROM mailing_mailing m JOIN mailing_contact c ON c.list_id=m.list_id
        WHERE m.id=$1 AND c.id=$2 AND c.email=$3 AND c.consent AND NOT EXISTS
        (SELECT 1 FROM mailing_blacklist b WHERE b.company_id=m.company_id AND b.email=c.email)
        ON CONFLICT(mailing_id,contact_id) DO NOTHING RETURNING id::bigint",&[&mailing,&contact,&email,&open,&click,&unsubscribe,&uid]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(Issued {
        id: row.try_get(0).map_err(|_| invalid())?,
        click: track.then(|| format!("{origin}/erp/mailing/c/{click}")),
        unsubscribe: format!("{origin}/erp/mailing/u/{unsubscribe}"),
    }))
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn html(text: &str, origin: &str, open: &str) -> String {
    // The template is plain text. Only URLs generated on our own HTTPS origin become links.
    let prefix = format!("{origin}/erp/mailing/");
    let mut out = String::from("<div style=\"white-space:pre-wrap\">");
    let mut rest = text;
    while let Some(at) = rest.find(&prefix) {
        out.push_str(&escaped(&rest[..at]));
        rest = &rest[at..];
        // A link ends with its code. The full stop or bracket after it belongs to the sentence.
        let link = rest.get(..prefix.len() + 34).filter(|url| {
            let code = &url[prefix.len()..];
            code.strip_prefix("c/")
                .or_else(|| code.strip_prefix("u/"))
                .is_some_and(token_valid)
        });
        let part = link.unwrap_or(&prefix);
        rest = &rest[part.len()..];
        let part = escaped(part);
        if link.is_some() {
            out.push_str(&format!("<a href=\"{part}\">{part}</a>"));
        } else {
            out.push_str(&part);
        }
    }
    out.push_str(&escaped(rest));
    out.push_str(&format!(
        "</div><img alt=\"\" width=\"1\" height=\"1\" src=\"{}/erp/mailing/o/{open}\">",
        escaped(origin)
    ));
    out
}
pub fn token_valid(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The deliveries of `campaign` that the relay refused or that stopped before they were sent.
pub(crate) async fn failed(tx: &mut Transaction, campaign: i64) -> Result<Vec<i64>> {
    tx.query(
        "SELECT o.id::bigint FROM mail_outgoing o JOIN mailing_trace t ON t.id=o.source_id
        WHERE o.company_id=(SELECT company_id FROM mailing_mailing WHERE id=$1) AND o.state='failed'
          AND o.source_model='mailing.trace' AND t.mailing_id=$1 ORDER BY o.id",
        &[&campaign],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(|_| invalid()))
    .collect()
}

#[methods(Trace, addon = "mass_mailing")]
impl Trace {
    /// Operators cannot open the technical outbox, so each recipient shows its own delivery.
    #[compute(depends=["sent_at"])]
    async fn _delivery(
        this: &RecordSet<Trace>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Trace>,
    ) -> Result<()> {
        let ids = this.as_records().ids();
        let rows=tx.query("SELECT DISTINCT ON (o.source_id) o.source_id::bigint,o.state::text,o.last_error::text FROM mail_outgoing o
            WHERE o.company_id IN (SELECT m.company_id FROM mailing_trace t JOIN mailing_mailing m ON m.id=t.mailing_id WHERE t.id=ANY($1::bigint[]))
              AND o.source_model='mailing.trace' AND o.source_id=ANY($1::bigint[]) ORDER BY o.source_id,o.id",&[&ids]).await?;
        let mut found = BTreeMap::new();
        for row in rows {
            let id: i64 = row.try_get(0).map_err(|_| invalid())?;
            let state: String = row.try_get(1).map_err(|_| invalid())?;
            let error: Option<String> = row.try_get(2).map_err(|_| invalid())?;
            found.insert(id, (state, error));
        }
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let (state, error) = id
                .as_real()
                .and_then(|id| found.get(&id.get()).cloned())
                .unzip();
            out.set(index, Trace::DELIVERY_STATE, state.map(Arc::<str>::from))?;
            out.set(
                index,
                Trace::DELIVERY_ERROR,
                error.flatten().map(Arc::<str>::from),
            )?;
        }
        Ok(())
    }
    #[method(override)]
    async fn write(
        _this: &RecordSet<Trace>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access(
            "Campaign delivery records are updated by the mail queue.",
        ))
    }
    #[method(override)]
    async fn upsert(
        _this: &RecordSet<Trace>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::access(
            "Campaign delivery records are updated by the mail queue.",
        ))
    }
    /// Native delivery hook for the recipient's stored subscription.
    #[method]
    async fn _outgoing_email_prepare(
        this: &RecordSet<Trace>,
        tx: &mut Transaction,
        recipient: String,
        body: String,
    ) -> Result<Prepared> {
        let company = company(this.env())?;
        let open = preflight(tx, this.as_records().int()?, &recipient, company).await?;
        Ok(Prepared {
            html: Some(html(&body, &origin(tx)?, &open)),
            // Only the hash of the code is stored; the campaign ended the body with this link.
            unsubscribe: body
                .rsplit_once("\n\nUnsubscribe: ")
                .map(|(_, url)| url.to_owned()),
        })
    }
    #[method]
    async fn _outgoing_email_accepted(this: &RecordSet<Trace>, tx: &mut Transaction) -> Result<()> {
        let rows=tx.query("UPDATE mailing_trace SET sent_at=now() AT TIME ZONE 'UTC' WHERE id=$1 AND sent_at IS NULL RETURNING mailing_id::bigint",&[&this.as_records().int()?]).await?;
        first_event(tx, &rows, "sent").await
    }
}

async fn preflight(
    tx: &mut Transaction,
    trace: i64,
    recipient: &str,
    company: i64,
) -> Result<String> {
    // A consent withdrawal touching this contact races the reservation as a row lock/serialization retry.
    let rows=tx.query("SELECT t.open_code::text FROM mailing_trace t JOIN mailing_mailing m ON m.id=t.mailing_id
            JOIN mailing_contact c ON c.id=t.contact_id AND c.list_id=m.list_id WHERE t.id=$1 AND c.email=$2 AND m.company_id=$3
            AND m.state<>'cancelled'
            AND c.consent AND (c.subscribed_at IS NULL OR c.subscribed_at<=t.create_date)
            AND NOT EXISTS (SELECT 1 FROM mailing_blacklist b WHERE b.company_id=m.company_id AND b.email=c.email)
            FOR SHARE OF c",&[&trace,&recipient,&company]).await?;
    let open = rows
        .first()
        .ok_or_else(|| Error::access("The campaign was cancelled, consent was withdrawn or the email address is blocked."))?
        .try_get::<_, String>(0)
        .map_err(|_| invalid())?;
    Ok(open)
}

/// Anonymous endpoints call only these token-bound operations, under a dedicated transaction.
/// No caller can supply a contact, company, campaign or a redirect destination.
pub async fn unsubscribe(tx: &mut Transaction, token: &str) -> Result<()> {
    if !token_valid(token) {
        return Err(Error::missing("Invalid mailing link."));
    }
    // The consent is withdrawn every time, the event counts once.
    let rows=tx.query("WITH target AS (SELECT id,contact_id FROM mailing_trace WHERE unsubscribe_hash=encode(sha256(convert_to($1,'UTF8')),'hex')),
        withdrawn AS (UPDATE mailing_contact c SET consent=false,unsubscribed_at=now() AT TIME ZONE 'UTC',write_date=now() AT TIME ZONE 'UTC' FROM target t WHERE c.id=t.contact_id AND c.consent RETURNING c.id)
        UPDATE mailing_trace t SET unsubscribed_at=now() AT TIME ZONE 'UTC' FROM target,withdrawn WHERE t.id=target.id AND withdrawn.id=target.contact_id AND t.unsubscribed_at IS NULL RETURNING t.mailing_id::bigint",&[&token]).await?;
    first_event(tx, &rows, "unsubscribed").await
}
pub async fn opened(tx: &mut Transaction, token: &str) -> Result<()> {
    if token_valid(token) {
        let rows=tx.query("WITH old AS (SELECT id,opened_at FROM mailing_trace WHERE open_code=$1 FOR UPDATE),
            hit AS (UPDATE mailing_trace t SET open_count=COALESCE(t.open_count,0)+1,opened_at=COALESCE(t.opened_at,now() AT TIME ZONE 'UTC') FROM old WHERE t.id=old.id
            RETURNING t.mailing_id::bigint,old.opened_at) SELECT mailing_id FROM hit WHERE opened_at IS NULL",&[&token]).await?;
        first_event(tx, &rows, "opened").await?;
    }
    Ok(())
}
pub async fn clicked(tx: &mut Transaction, token: &str) -> Result<Option<String>> {
    if !token_valid(token) {
        return Ok(None);
    }
    let rows=tx.query("SELECT t.id::bigint,l.code::text,(SELECT name::text FROM utm_source WHERE id=m.source_id),(SELECT name::text FROM utm_medium WHERE id=m.medium_id),(SELECT name::text FROM utm_campaign WHERE id=m.campaign_id) FROM mailing_trace t JOIN mailing_mailing m ON m.id=t.mailing_id
        JOIN link_tracker l ON l.id=m.tracked_link_id AND l.company_id=m.company_id AND l.active WHERE t.click_code=$1",&[&token]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let link: String = row.try_get(1).map_err(|_| invalid())?;
    let tags = [
        row.try_get(2).map_err(|_| invalid())?,
        row.try_get(3).map_err(|_| invalid())?,
        row.try_get(4).map_err(|_| invalid())?,
    ];
    let dest = erp_addon_link_tracker::follow_with_tags(tx, &link, tags).await?;
    if dest.is_some() {
        let id: i64 = row.try_get(0).map_err(|_| invalid())?;
        let rows=tx.query("WITH old AS (SELECT id,clicked_at FROM mailing_trace WHERE id=$1 FOR UPDATE),
            hit AS (UPDATE mailing_trace t SET click_count=COALESCE(t.click_count,0)+1,clicked_at=COALESCE(t.clicked_at,now() AT TIME ZONE 'UTC') FROM old WHERE t.id=old.id
            RETURNING t.mailing_id::bigint,old.clicked_at) SELECT mailing_id FROM hit WHERE clicked_at IS NULL",&[&id]).await?;
        first_event(tx, &rows, "clicked").await?;
    }
    Ok(dest)
}

async fn first_event(
    tx: &mut Transaction,
    rows: &[erp_sdk::Row],
    kind: &'static str,
) -> Result<()> {
    if let Some(row) = rows.first() {
        crate::performance::count(tx, row.try_get(0).map_err(|_| invalid())?, kind).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_html_escapes_operator_content_and_uses_distinct_capability_links() {
        let origin = "https://newsletter.erpforall.example.id";
        let code = "0123456789abcdef0123456789abcdef";
        let body = format!("<script> & \"Hello\"\n{origin}/erp/mailing/u/{code}");
        let message = html(&body, origin, code);
        assert!(message.contains("&lt;script&gt; &amp; &quot;Hello&quot;"));
        assert!(message.contains(&format!("href=\"{origin}/erp/mailing/u/{code}\"")));
        assert!(message.contains(&format!("src=\"{origin}/erp/mailing/o/{code}\"")));
        assert!(!token_valid("../test"));
    }
    #[test]
    fn a_link_inside_a_sentence_keeps_its_punctuation_outside() {
        let origin = "https://newsletter.erpforall.example.id";
        let code = "0123456789abcdef0123456789abcdef";
        let url = format!("{origin}/erp/mailing/c/{code}");
        let link = format!("<a href=\"{url}\">{url}</a>");
        let message = html(&format!("Buka {url}. ({url}) <{url}>\n{url}"), origin, code);
        assert!(
            message.contains(&format!(
                ">Buka {link}. ({link}) &lt;{link}&gt;\n{link}</div>"
            )),
            "{message}"
        );
        // Neither another path of this server nor a cut code becomes a link.
        for text in [
            format!("{origin}/erp/mailing/o/{code} é"),
            format!("{origin}/erp/mailing/c/{}é", &code[1..]),
            format!("{origin}/erp/mailing/"),
        ] {
            let message = html(&text, origin, code);
            assert!(message.contains(&format!(">{text}</div>")), "{message}");
        }
    }
}

#[cfg(test)]
mod delivery_fixture;
