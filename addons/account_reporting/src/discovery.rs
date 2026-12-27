// SPDX-License-Identifier: MIT OR Apache-2.0
//! Financial definitions for the Report Center. The providers own all calculations.
use erp_addon_reporting::discovery::{Metric, ReportGuide};

const fn amount(label: &'static str, definition: &'static str, drill: &'static str) -> Metric {
    Metric {
        label,
        definition,
        unit: "Company currency",
        drill,
    }
}

const ITEMS: &str = "Open journal items";

pub(super) static RECEIVABLE: ReportGuide = ReportGuide {
    area: "Accounting",
    description: "Outstanding customer balances by due date and overdue age.",
    questions: &[
        "Which customers owe us money today?",
        "Which invoices are overdue?",
    ],
    roles: &["Collections", "Accountant"],
    dimensions: &["Customer", "Due date", "Aging bucket"],
    dates: "Historical balances require certified company-currency matches through the cutoff. Aging uses the due date or, if absent, the accounting date.",
    source: "Posted, open receivable journal items",
    freshness: "Reads current residuals or reconstructs past balances from dated matching records.",
    requires: &[
        (
            "account.move.line",
            &[
                "company_id",
                "partner_id",
                "date_maturity",
                "date",
                "amount_residual",
                "currency_id",
                "balance",
                "parent_state",
                "full_reconcile_id",
                "account_id",
                "journal_id",
            ],
        ),
        ("res.partner", &["name"]),
    ],
    metrics: &[
        amount(
            "total",
            "Total outstanding receivables across all aging buckets.",
            ITEMS,
        ),
        amount("not_due", "Amounts due on the cutoff or later.", ITEMS),
        amount(
            "d1_30",
            "First overdue interval (1–30 days by default).",
            ITEMS,
        ),
        amount(
            "d31_60",
            "Second overdue interval (31–60 days by default).",
            ITEMS,
        ),
        amount(
            "d61_90",
            "Third overdue interval (61–90 days by default).",
            ITEMS,
        ),
        amount(
            "d91_120",
            "Fourth overdue interval (91–120 days by default).",
            ITEMS,
        ),
        amount(
            "older",
            "Older overdue amounts beyond four intervals.",
            ITEMS,
        ),
    ],
};

pub(super) static BUDGET: ReportGuide = ReportGuide {
    area: "Budgeting",
    description: "Compare released budget with reservations, commitments and actual spending to see available funds.",
    questions: &[
        "How much budget is available?",
        "What purchase commitments are still open?",
    ],
    roles: &["Budget controller", "Accountant"],
    dimensions: &["Budget", "Budget line"],
    dates: "The selected period includes overlapping budgets and lines. Amounts cover each whole line and show current exposure, without reconstructing historical balances.",
    source: "Confirmed, validated and completed budget lines",
    freshness: "Reads stored budget line balances when the report runs.",
    requires: &[
        (
            "account.budget",
            &[
                "company_id",
                "name",
                "state",
                "date_from",
                "date_to",
                "budget_type",
            ],
        ),
        (
            "account.budget.line",
            &[
                "budget_id",
                "company_id",
                "name",
                "date_from",
                "date_to",
                "original_amount",
                "revision_amount",
                "released_amount",
                "reserved_amount",
                "committed_amount",
                "practical_amount",
            ],
        ),
    ],
    metrics: &[
        amount(
            "original",
            "Initial budget before revisions.",
            "Budget line",
        ),
        amount(
            "revision",
            "Changes from approved amendments.",
            "Approved budget amendments",
        ),
        amount(
            "released",
            "Released budget authorized for use.",
            "Budget line",
        ),
        amount(
            "reserved",
            "Open purchase request reservations.",
            "Purchase request reservations",
        ),
        amount(
            "committed",
            "Outstanding purchase order commitments after billing.",
            "Open purchase commitments",
        ),
        amount(
            "actual",
            "Actual spending or income recorded against this line.",
            "Budget actuals",
        ),
        amount(
            "available",
            "Available funds equal released budget less reservations, commitments and actuals.",
            "Budget line",
        ),
        Metric {
            label: "util_pct",
            definition: "Reservations, commitments and actuals as a share of released budget. Zero when nothing is released.",
            unit: "Percent",
            drill: "Budget line",
        },
    ],
};
