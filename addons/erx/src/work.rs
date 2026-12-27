// SPDX-License-Identifier: MIT OR Apache-2.0
//! Read-only queues for business documents, independent of reminders.
//! The caller chooses a rule key, never a model, field, company or domain.
use super::{Window, authorize_work};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Operation, PrincipalKind};

mod inbox;

const OPEN_LIMIT: u64 = 200;

#[model(name = "erx.work", description = "Work across apps", kind = "abstract")]
pub struct Work {}

#[methods(Work, addon = "erx")]
impl Work {
    /// Only counts and rule descriptions leave the server in the overview.
    #[method]
    #[rpc(effect = read, model)]
    pub async fn erp_erx_work(this: &RecordSet<Work>, tx: &mut Transaction) -> Result<Value> {
        let env = this.env().without_default_overrides();
        authorize_work(tx, &env).await?;
        overview(tx, &env, false).await
    }

    /// Review operational priorities and next steps across permitted applications.
    /// Use each group's document_count for the number of documents. Never count
    /// or sum groups, which may overlap. Follow priority_rank starting with 1.
    /// A delegated connection must be read-only.
    #[method]
    #[rpc(effect = read, model, assistant = offer)]
    pub async fn agent_brief(this: &RecordSet<Work>, tx: &mut Transaction) -> Result<Value> {
        let env = this.env().without_default_overrides();
        if !tx.has_group(&env, "erx.group_delegate").await? {
            return Err(Error::access("ERX delegation is disabled."));
        }
        let principal = env.principal();
        if principal.kind() == PrincipalKind::Agent {
            if env.su()
                || !principal.scope().is_some_and(|scope| {
                    scope.read_only()
                        && scope.models().allows("erx.work")
                        && scope.methods().allows("agent_brief")
                })
                || principal.companies().current().map(|id| id.get()) != env.company_id()?
                || !tx.has_group(&env, "erx.group_work").await?
            {
                return Err(Error::access(
                    "Use a read-only ERX connection in its active company.",
                ));
            }
        } else {
            authorize_work(tx, &env).await?;
        }
        overview(tx, &env, true).await
    }

    /// A fresh, bounded selection. The source form owns every business action.
    #[method]
    #[rpc(effect = read, model)]
    pub async fn erp_erx_work_action(
        this: &RecordSet<Work>,
        tx: &mut Transaction,
        key: String,
    ) -> Result<Value> {
        let env = this.env().without_default_overrides();
        authorize_work(tx, &env).await?;
        let window = Window::current(tx, &env).await?;
        let rule = rules(&window, env.uid(), tx.now().unwrap_or_else(DateTime::now))?
            .into_iter()
            .find(|rule| rule.key == key)
            .ok_or_else(unavailable)?;
        if !rule.available(&env, tx).await? {
            return Err(unavailable());
        }
        let records = env
            .records(rule.model)?
            .search_with(
                tx,
                &rule.filter,
                &SearchOptions::new().order(rule.order).limit(OPEN_LIMIT),
            )
            .await?;
        rule.action(records.ids(), env.lang())
    }
}

async fn overview(tx: &mut Transaction, env: &Env, brief: bool) -> Result<Value> {
    let window = Window::current(tx, env).await?;
    let mut groups = Vec::new();
    let mut in_scope = false;
    for rule in rules(&window, env.uid(), tx.now().unwrap_or_else(DateTime::now))? {
        // Admission of the tool alone never authorizes every source model.
        if env
            .principal()
            .scope()
            .is_some_and(|s| !s.models().allows(rule.model))
            || !rule.available(env, tx).await?
        {
            continue;
        }
        in_scope = true;
        let count = env
            .records(rule.model)?
            .search_count(tx, &rule.filter, None)
            .await?;
        if count > 0 {
            // Rank only visible, nonempty groups. Gaps could reveal restricted work.
            groups.push(rule.summary(count, groups.len() + 1, env.lang(), brief));
        }
    }
    if !in_scope && env.principal().kind() == PrincipalKind::Agent {
        return Err(Error::access(
            "No readable ERX sources in the connection scope.",
        ));
    }
    let data = if brief {
        json!({"asOf":window.today.to_string(),"groups":groups})
    } else {
        json!({"company_id":window.company,"today":window.today.to_string(),"groups":groups})
    };
    Ok(Value::Json(Arc::new(data)))
}

fn unavailable() -> Error {
    Error::validation("This work group is no longer available. Refresh My work.")
}

type Label = (&'static str, &'static str);

fn text(label: Label, lang: Option<&str>) -> &'static str {
    if lang.is_some_and(|code| code.starts_with("id")) {
        label.1
    } else {
        label.0
    }
}

struct Rule {
    key: &'static str,
    model: &'static str,
    area: Label,
    name: Label,
    hint: Label,
    priority: &'static str,
    order: &'static str,
    filter: Domain,
}

impl Rule {
    async fn available(&self, env: &Env, tx: &mut Transaction) -> Result<bool> {
        if env.registry().model(self.model).is_none() {
            return Ok(false);
        }
        env.records(self.model)?
            .has_access(tx, Operation::Read)
            .await
    }

    fn summary(&self, count: u64, rank: usize, lang: Option<&str>, brief: bool) -> Json {
        let mut row = json!({
            "key": self.key, "priority_rank": rank,
            "domain": text(self.area, lang), "name": text(self.name, lang),
            "hint": text(self.hint, lang), "priority": self.priority,
            "document_count": count, "count": count
        });
        // Only the interactive overview can open a source list.
        if !brief {
            row["model"] = json!(self.model);
            row["truncated"] = json!(count > OPEN_LIMIT);
        }
        row
    }

    fn action(&self, ids: Vec<i64>, lang: Option<&str>) -> Result<Value> {
        if ids.is_empty() {
            return Err(unavailable());
        }
        // Keep the original criteria in addition to the allowed IDs. If a record
        // changes between this request and opening the list it must still qualify.
        let mut domain = self.filter.to_json()?;
        domain
            .as_array_mut()
            .ok_or_else(|| Error::invariant("Expected a list domain."))?
            .insert(0, json!(["id", "in", ids]));
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window", "target": "current",
            "name": text(self.name, lang), "res_model": self.model,
            "views": [[false, "list"], [false, "form"]], "context": {},
            "domain": domain,
        }))))
    }
}

fn rules(window: &Window, user: i64, now: DateTime) -> Result<Vec<Rule>> {
    let company = Domain::field("company_id")?.eq(window.company);
    let state = Domain::field("state")?;
    let today = window.today.to_string();
    let instant = now.to_string();
    let due = |name: &str, until: &str| -> Result<Domain> {
        let field = Domain::field(name)?;
        Ok(field.ne(false) & field.le(until))
    };
    let invoice_due = state.eq("posted")
        & Domain::field("payment_state")?.in_(vec!["not_paid", "partial"])
        & due("invoice_date_due", &today)?;
    let mut rules = vec![
        Rule {
            key: "sale_expiring",
            model: "sale.order",
            area: ("Sales", "Penjualan"),
            name: (
                "My quotes expiring today",
                "Penawaran saya yang berakhir hari ini",
            ),
            hint: (
                "Check sent quotes due today before contacting the customer.",
                "Periksa penawaran terkirim yang berakhir hari ini sebelum menghubungi pelanggan.",
            ),
            priority: "due",
            order: "id asc",
            filter: state.eq("sent")
                & Domain::field("user_id")?.eq(user)
                & Domain::field("validity_date")?.eq(today.as_str()),
        },
        Rule {
            key: "crm_due",
            model: "crm.lead",
            area: ("CRM", "CRM"),
            name: ("Expected close due", "Target penutupan telah tiba"),
            hint: (
                "Review open leads and opportunities with an expected closing date of today or earlier.",
                "Periksa prospek dan peluang terbuka dengan target penutupan hari ini atau sebelumnya.",
            ),
            priority: "due",
            order: "date_deadline asc, id asc",
            filter: state.eq("open") & due("date_deadline", &today)?,
        },
        Rule {
            key: "stock_due",
            model: "stock.picking",
            area: ("Inventory", "Persediaan"),
            name: ("Transfers awaiting stock", "Transfer menunggu ketersediaan"),
            hint: (
                "The scheduled time has arrived. Check dependencies and reservations on waiting or confirmed transfers.",
                "Jadwal transfer sudah tiba. Periksa operasi terkait dan reservasi transfer yang menunggu atau terkonfirmasi.",
            ),
            priority: "due",
            order: "scheduled_date asc, id asc",
            filter: state.in_(vec!["confirmed", "waiting"]) & due("scheduled_date", &instant)?,
        },
        Rule {
            key: "mrp_due",
            model: "mrp.production",
            area: ("Manufacturing", "Manufaktur"),
            name: ("Production start due", "Jadwal mulai produksi telah tiba"),
            hint: (
                "Review components and capacity on released orders whose start time has arrived.",
                "Periksa komponen dan kapasitas untuk perintah yang sudah dirilis dan mencapai jadwal mulai.",
            ),
            priority: "due",
            order: "scheduled_date asc, id asc",
            filter: state.eq("released") & due("scheduled_date", &instant)?,
        },
        Rule {
            key: "finance_receivable",
            model: "account.move",
            area: ("Finance", "Keuangan"),
            name: ("Customer invoices due", "Faktur pelanggan jatuh tempo"),
            hint: (
                "Check posted invoices due by today that are unpaid or partially paid.",
                "Periksa faktur yang sudah dibukukan dan jatuh tempo hingga hari ini namun belum lunas.",
            ),
            priority: "due",
            order: "invoice_date_due asc, id asc",
            filter: invoice_due.clone() & Domain::field("move_type")?.eq("out_invoice"),
        },
        Rule {
            key: "finance_payable",
            model: "account.move",
            area: ("Finance", "Keuangan"),
            name: ("Vendor bills due", "Tagihan pemasok jatuh tempo"),
            hint: (
                "Review unpaid or partially paid posted bills due by today before planning payment.",
                "Periksa tagihan pemasok yang sudah dibukukan dan jatuh tempo hingga hari ini namun belum lunas.",
            ),
            priority: "due",
            order: "invoice_date_due asc, id asc",
            filter: invoice_due & Domain::field("move_type")?.eq("in_invoice"),
        },
        Rule {
            key: "project_due",
            model: "project.task",
            area: ("Projects", "Proyek"),
            name: ("Open tasks due", "Tugas terbuka jatuh tempo"),
            hint: (
                "Review active tasks due by today. Check blockers before updating progress.",
                "Periksa kendala tugas aktif yang jatuh tempo hingga hari ini sebelum memperbarui kemajuan.",
            ),
            priority: "due",
            order: "date_deadline asc, id asc",
            filter: Domain::field("active")?.eq(true)
                & Domain::field("project_id")?.not_any(Domain::field("active")?.eq(false))
                & state.in_(vec![
                    "in_progress",
                    "waiting",
                    "changes_requested",
                    "approved",
                ])
                & due("date_deadline", &today)?,
        },
        Rule {
            key: "helpdesk_due",
            model: "helpdesk.ticket",
            area: ("Helpdesk", "Layanan pelanggan"),
            name: ("Customer update due", "Pembaruan untuk pelanggan"),
            hint: (
                "Check the conversation on active tickets whose next update is due.",
                "Baca percakapan pada tiket aktif yang sudah mencapai jadwal pemberitahuan berikutnya.",
            ),
            priority: "due",
            order: "next_update_at asc, id asc",
            filter: Domain::field("active")?.eq(true)
                & state.in_(vec!["new", "open"])
                & due("next_update_at", &instant)?,
        },
        Rule {
            key: "recruitment_due",
            model: "hr.applicant",
            area: ("Recruitment", "Rekrutmen"),
            name: ("Applicant follow-up due", "Jadwal tindak lanjut pelamar"),
            hint: (
                "Review applications with a next action due by today before scheduling the next step.",
                "Periksa lamaran aktif yang jatuh tempo hingga hari ini sebelum menjadwalkan langkah berikutnya.",
            ),
            priority: "due",
            order: "next_action_date asc, id asc",
            filter: state.in_(vec!["applied", "screening", "interview", "offer"])
                & due("next_action_date", &today)?,
        },
        Rule {
            key: "onboarding_due",
            model: "hr.onboarding.task",
            area: ("HR", "SDM"),
            name: (
                "My onboarding tasks due",
                "Tugas orientasi saya jatuh tempo",
            ),
            hint: (
                "Check your outstanding onboarding tasks due by today.",
                "Periksa tugas orientasi Anda yang belum selesai dan jatuh tempo hingga hari ini.",
            ),
            priority: "due",
            order: "due_date asc, id asc",
            filter: state.eq("todo")
                & Domain::field("assignee_id")?.eq(user)
                & due("due_date", &today)?,
        },
        Rule {
            key: "pos_due",
            model: "pos.session",
            area: ("Point of sale", "Kasir"),
            name: (
                "Register shifts due to close",
                "Giliran kasir perlu ditutup",
            ),
            hint: (
                "The scheduled end has passed. Reconcile the open register session before closing.",
                "Jadwal berakhir sudah tiba. Cocokkan saldo sesi kasir yang masih terbuka sebelum penutupan.",
            ),
            priority: "due",
            order: "ends_at asc, id asc",
            filter: state.eq("open") & due("ends_at", &instant)?,
        },
        Rule {
            key: "marketing_due",
            model: "mailing.mailing",
            area: ("Email marketing", "Pemasaran email"),
            name: ("Scheduled send due", "Jadwal pengiriman telah tiba"),
            hint: (
                "Check campaigns still scheduled at or after their send time. Verify delivery status before retrying.",
                "Periksa kampanye yang masih berstatus terjadwal setelah waktu kirim tiba. Pastikan status pengiriman sebelum mencoba lagi.",
            ),
            priority: "due",
            order: "scheduled_at asc, id asc",
            // Without a date a campaign is due as soon as it is queued.
            filter: state.eq("scheduled")
                & (due("scheduled_at", &instant)? | Domain::field("scheduled_at")?.eq(false)),
        },
        Rule {
            key: "documents_due",
            model: "documents.request",
            area: ("Documents", "Dokumen"),
            name: ("My file requests due", "Permintaan dokumen untuk saya"),
            hint: (
                "Review open requests assigned to you and the deadline before uploading the file.",
                "Periksa permintaan yang ditugaskan kepada Anda dan tenggatnya sebelum mengunggah berkas.",
            ),
            priority: "due",
            order: "deadline asc, id asc",
            filter: state.eq("open")
                & Domain::field("assignee_id")?.eq(user)
                & due("deadline", &today)?,
        },
        Rule {
            key: "asset_due",
            model: "account.asset.depreciation.run",
            area: ("Fixed assets", "Aset tetap"),
            name: ("Depreciation runs due", "Jadwal penyusutan telah tiba"),
            hint: (
                "Review draft depreciation runs whose cutoff date has arrived before posting.",
                "Periksa draf penyusutan yang sudah mencapai tanggal batas sebelum membukukannya.",
            ),
            priority: "due",
            order: "cutoff_date asc, id asc",
            filter: state.eq("draft") & due("cutoff_date", &today)?,
        },
        Rule {
            key: "recurring_due",
            model: "account.recurring.entry",
            area: ("Finance", "Keuangan"),
            name: ("Recurring entries due", "Jadwal jurnal berulang telah tiba"),
            hint: (
                "Check the next posting date on active schedules and verify prior entries.",
                "Periksa tanggal pembukuan berikutnya pada jadwal aktif dan cocokkan jurnal sebelumnya.",
            ),
            priority: "due",
            order: "next_date asc, id asc",
            filter: state.eq("running") & due("next_date", &today)?,
        },
        Rule {
            key: "mrp_supply_due",
            model: "mrp.supply.proposal",
            area: ("Manufacturing", "Manufaktur"),
            name: ("Supply proposals due", "Jadwal pengadaan telah tiba"),
            hint: (
                "Procurement should start by today. Check quantities and lead times on open proposals.",
                "Pengadaan perlu dimulai paling lambat hari ini. Periksa kuantitas dan waktu tunggu pada usulan terbuka.",
            ),
            priority: "due",
            order: "start_date asc, id asc",
            filter: state.eq("proposed") & due("start_date", &today)?,
        },
        Rule {
            key: "sale_invoice",
            model: "sale.order",
            area: ("Sales", "Penjualan"),
            name: ("Orders to invoice", "Pesanan perlu ditagih"),
            hint: (
                "Check billable quantities on confirmed sales orders before invoicing.",
                "Periksa kuantitas yang bisa ditagih pada pesanan terkonfirmasi sebelum membuat faktur.",
            ),
            priority: "ready",
            order: "date_order asc, id asc",
            filter: state.eq("sale") & Domain::field("invoice_status")?.eq("to invoice"),
        },
        Rule {
            key: "purchase_review",
            model: "purchase.order",
            area: ("Purchasing", "Pembelian"),
            name: ("Orders awaiting approval", "Pesanan menunggu persetujuan"),
            hint: (
                "Review purchase terms and check the approval status on the order.",
                "Tinjau syarat pembelian dan periksa status persetujuan pada pesanan.",
            ),
            priority: "ready",
            order: "date_order asc, id asc",
            filter: state.eq("to approve"),
        },
        Rule {
            key: "purchase_request",
            model: "purchase.request",
            area: ("Purchasing", "Pembelian"),
            name: (
                "Submitted purchase requests",
                "Permintaan pembelian diajukan",
            ),
            hint: (
                "Check quantities and justification on submitted requests before procurement.",
                "Periksa jumlah dan alasan permintaan yang sudah diajukan sebelum pengadaan.",
            ),
            priority: "ready",
            order: "date asc, id asc",
            filter: state.eq("submitted"),
        },
        Rule {
            key: "stock_ready",
            model: "stock.picking",
            area: ("Inventory", "Persediaan"),
            name: ("Transfers ready", "Transfer siap diproses"),
            hint: (
                "Review reserved quantities and lot details before validating a ready transfer.",
                "Periksa jumlah yang direservasi dan rincian lot sebelum memvalidasi transfer yang siap diproses.",
            ),
            priority: "ready",
            order: "scheduled_date asc, id asc",
            filter: state.eq("assigned"),
        },
        Rule {
            key: "mrp_ready",
            model: "mrp.production",
            area: ("Manufacturing", "Manufaktur"),
            name: ("Production awaiting close", "Produksi menunggu penutupan"),
            hint: (
                "Check reported output and consumption on produced orders before closing.",
                "Periksa hasil produksi dan konsumsi komponen pada perintah yang sudah diproduksi sebelum penutupan.",
            ),
            priority: "ready",
            order: "scheduled_date asc, id asc",
            filter: state.eq("produced"),
        },
        Rule {
            key: "quality_ready",
            model: "quality.check",
            area: ("Quality", "Mutu"),
            name: ("Inspections pending", "Pemeriksaan mutu tertunda"),
            hint: (
                "Review the inspection instructions before recording a result on an unchecked item.",
                "Tinjau petunjuk inspeksi untuk pemeriksaan yang belum memiliki hasil.",
            ),
            priority: "ready",
            order: "id asc",
            filter: Domain::field("quality_state")?.eq("none"),
        },
        Rule {
            key: "hr_leave",
            model: "hr.leave.request",
            area: ("HR", "SDM"),
            name: (
                "Leave requests under review",
                "Pengajuan cuti dalam peninjauan",
            ),
            hint: (
                "Check dates and the current review stage for submitted requests or those with HR.",
                "Periksa tanggal dan tahap peninjauan pengajuan yang sudah dikirim atau sedang ditangani SDM.",
            ),
            priority: "ready",
            order: "start_on asc, id asc",
            filter: state.in_(vec!["submitted", "hr"]),
        },
        Rule {
            key: "hr_expense",
            model: "hr.expense",
            area: ("Expenses", "Pengeluaran"),
            name: ("Submitted expenses", "Klaim biaya diajukan"),
            hint: (
                "Check receipts and allocations on submitted expenses.",
                "Periksa bukti transaksi dan alokasi pada klaim biaya yang diajukan.",
            ),
            priority: "ready",
            order: "date asc, id asc",
            filter: state.eq("submitted"),
        },
        Rule {
            key: "timesheet_review",
            model: "hr.timesheet.week",
            area: ("Timesheets", "Lembar waktu"),
            name: ("Submitted timesheets", "Lembar waktu diajukan"),
            hint: (
                "Review submitted weeks against the recorded work before approval.",
                "Cocokkan laporan mingguan yang diajukan dengan pekerjaan yang tercatat sebelum persetujuan.",
            ),
            priority: "ready",
            order: "week_start asc, id asc",
            filter: state.eq("submitted"),
        },
        Rule {
            key: "payroll_review",
            model: "hr.payslip.run",
            area: ("Payroll", "Penggajian"),
            name: ("Computed payroll runs", "Penggajian selesai dihitung"),
            hint: (
                "Review computed payroll periods before approval.",
                "Periksa periode penggajian yang sudah dihitung sebelum persetujuan.",
            ),
            priority: "ready",
            order: "date_from asc, id asc",
            filter: state.eq("computed"),
        },
        Rule {
            key: "valuation_review",
            model: "stock.cost.adjustment",
            area: ("Inventory valuation", "Valuasi persediaan"),
            name: (
                "Cost adjustments awaiting review",
                "Penyesuaian biaya menunggu tinjauan",
            ),
            hint: (
                "Verify the posting book and supporting entries before a second manager approves the adjustment.",
                "Cocokkan buku valuasi dan bukti pendukung sebelum manajer kedua menyetujui penyesuaian.",
            ),
            priority: "ready",
            order: "date asc, id asc",
            filter: state.eq("submitted"),
        },
        Rule {
            key: "posting_review",
            model: "stock.posting.transition",
            area: ("Inventory valuation", "Valuasi persediaan"),
            name: (
                "Cost method changes submitted",
                "Usulan perubahan metode biaya",
            ),
            hint: (
                "Check the posting book, effective date and proposed costing method before approval.",
                "Periksa buku valuasi, tanggal berlaku dan usulan metode penentuan biaya sebelum persetujuan.",
            ),
            priority: "ready",
            order: "date asc, id asc",
            filter: state.eq("submitted"),
        },
        Rule {
            key: "landed_cost_review",
            model: "stock.landed.cost",
            area: ("Inventory valuation", "Valuasi persediaan"),
            name: (
                "Landed costs awaiting approval",
                "Biaya perolehan menunggu persetujuan",
            ),
            hint: (
                "Review the linked cost requests and allocations before finalizing landed costs.",
                "Periksa pengajuan biaya terkait dan alokasinya sebelum menetapkan biaya perolehan.",
            ),
            priority: "ready",
            order: "date asc, id asc",
            filter: state.eq("awaiting_cost"),
        },
        Rule {
            key: "signature_review",
            model: "sign.request",
            area: ("Signatures", "Tanda tangan"),
            name: (
                "My declined signature requests",
                "Permintaan tanda tangan saya ditolak",
            ),
            hint: (
                "Check why a request you sent was declined before revising the document.",
                "Periksa alasan penolakan permintaan yang Anda kirim sebelum memperbaiki dokumen.",
            ),
            priority: "ready",
            order: "id asc",
            filter: state.eq("declined") & Domain::field("sender_id")?.eq(user),
        },
    ];
    for rule in &mut rules {
        // File requests inherit their company and read rules from the folder.
        let scope = if rule.model == "documents.request" {
            Domain::field("folder_id.company_id")?.eq(window.company)
        } else {
            company.clone()
        };
        rule.filter = scope & rule.filter.clone();
    }
    // Preserve the business rule order within each priority, independent of
    // localized labels and document volume.
    rules.sort_by_key(|rule| rule.priority != "due");
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn catalog() -> Vec<Rule> {
        let today = Date::from_ymd(2032, 3, 2).unwrap();
        let window = Window { company: 7, today };
        rules(
            &window,
            31,
            DateTime::from_parts(today, 10, 15, 0, 0).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn every_queue_is_company_bound_and_opens_only_the_reviewed_records() {
        let mut keys = BTreeSet::new();
        for rule in catalog() {
            assert!(keys.insert(rule.key));
            assert!(matches!(rule.priority, "due" | "ready"));
            assert!(rule.action(vec![], None).is_err());
            let Value::Json(action) = rule.action(vec![11, 12], Some("id_ID")).unwrap() else {
                panic!("Expected a window action");
            };
            assert_eq!(action["res_model"], rule.model);
            assert_eq!(action["name"], rule.name.1);
            assert_eq!(action["domain"][0], json!(["id", "in", [11, 12]]));
            let terms = action["domain"].as_array().unwrap();
            let scope = if rule.key == "documents_due" {
                assert!(terms.contains(&json!(["assignee_id", "=", 31])));
                "folder_id.company_id"
            } else {
                "company_id"
            };
            assert!(terms.contains(&json!([scope, "=", 7])));
            // The tasks of an archived project are left out.
            if rule.key == "project_due" {
                assert!(action["domain"].to_string().contains("\"not any\""));
            }
            Domain::from_json(&action["domain"]).unwrap();
            assert_eq!(
                terms[1..],
                rule.filter.to_json().unwrap().as_array().unwrap()[..]
            );
        }
    }

    #[test]
    fn overview_contains_only_localized_counts_and_marks_a_bounded_drilldown() {
        let rules = catalog();
        let stock = rules.iter().find(|r| r.key == "stock_ready").unwrap();
        let summary = stock.summary(200, 2, Some("id_ID"), false);
        assert_eq!(
            summary,
            json!({
                "key": "stock_ready", "model": "stock.picking",
                "domain": "Persediaan", "name": "Transfer siap diproses",
                "hint": stock.hint.1, "priority": "ready", "priority_rank": 2,
                "document_count": 200, "count": 200, "truncated": false
            })
        );
        let more = stock.summary(201, 2, Some("en_US"), false);
        assert_eq!(more["truncated"], true);
        assert_eq!(more["count"], 201);
        assert_eq!(more["document_count"], 201);
        assert_eq!(more["domain"], "Inventory");
    }

    #[test]
    fn brief_keeps_due_work_first_and_full_counts_without_drilldown_data() {
        let rules = catalog();
        let split = rules.partition_point(|r| r.priority == "due");
        assert!(rules[..split].iter().all(|r| r.priority == "due"));
        assert!(rules[split..].iter().all(|r| r.priority == "ready"));
        assert_eq!(rules[0].key, "sale_expiring");
        assert_eq!(rules[split].key, "sale_invoice");
        let row = rules[split].summary(201, 2, None, true);
        assert_eq!(row["priority_rank"], 2);
        assert_eq!(row["document_count"], 201);
        assert_eq!(row["count"], row["document_count"]);
        assert!(row.get("model").is_none());
        assert!(row.get("truncated").is_none());
    }

    #[test]
    fn quotation_rule_uses_the_salesperson_and_local_expiration_date() {
        let rules = catalog();
        let quote = rules.iter().find(|r| r.key == "sale_expiring").unwrap();
        let wire = quote.filter.to_json().unwrap();
        let terms = wire.as_array().unwrap();
        assert!(terms.contains(&json!(["user_id", "=", 31])));
        assert!(terms.contains(&json!(["validity_date", "=", "2032-03-02"])));
        assert!(terms.contains(&json!(["state", "=", "sent"])));
    }
}
