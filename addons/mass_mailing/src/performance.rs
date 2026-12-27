// SPDX-License-Identifier: MIT OR Apache-2.0
//! Daily distinct-recipient events shared without disclosing contact identities or tracking codes.
use super::*;

#[model(name="mailing.performance",description="Daily Campaign Performance",order="date desc,id desc",
company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_day","UNIQUE(mailing_id,date)","A campaign has one performance row per day.")])]
pub struct DailyPerformance {
    #[field(char, required, readonly)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mailing.mailing",
        required,
        readonly,
        index,
        ondelete = "cascade"
    )]
    pub mailing_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        readonly,
        index,
        ondelete = "cascade"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "utm.campaign",
        readonly,
        index,
        ondelete = "set null",
        string = "UTM Campaign"
    )]
    pub campaign_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "crm.team",
        readonly,
        index,
        ondelete = "restrict",
        string = "Sales team"
    )]
    pub team_id: Option<RecId>,
    #[field(date, required, readonly, index)]
    pub date: Option<Date>,
    #[field(integer, readonly)]
    pub sent_count: i32,
    #[field(integer, readonly)]
    pub opened_count: i32,
    #[field(integer, readonly)]
    pub clicked_count: i32,
    #[field(integer, readonly)]
    pub unsubscribed_count: i32,
}

pub(crate) async fn count(tx: &mut Transaction, mailing: i64, event: &'static str) -> Result<()> {
    tx.execute("INSERT INTO mailing_performance (mailing_id,date,name,company_id,campaign_id,team_id,sent_count,opened_count,clicked_count,unsubscribed_count)
        SELECT m.id,(now() AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date,m.name,m.company_id,m.campaign_id,m.team_id,($2='sent')::int,($2='opened')::int,($2='clicked')::int,($2='unsubscribed')::int
        FROM mailing_mailing m JOIN res_company c ON c.id=m.company_id WHERE m.id=$1 ON CONFLICT(mailing_id,date) DO UPDATE SET sent_count=mailing_performance.sent_count+EXCLUDED.sent_count,
        opened_count=mailing_performance.opened_count+EXCLUDED.opened_count,clicked_count=mailing_performance.clicked_count+EXCLUDED.clicked_count,
        unsubscribed_count=mailing_performance.unsubscribed_count+EXCLUDED.unsubscribed_count",&[&mailing,&event]).await?;
    Ok(())
}
