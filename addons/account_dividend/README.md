# Shareholders & Dividends

[ERPForAll](https://erfora.org/) · [Accounting and reporting](../README.md#accounting-and-reporting)

Install `account_dividend` and open **Accounting → Dividends**. One resolution allocates one gross cash dividend in the issuer's currency to its direct legal shareholders. A separate view traces the same money through group companies. It never creates a second liability.

## Who receives the money?

Suppose five subsidiaries each declare IDR 100 million. A holding company owns the first three outright and owns 70% of each of the other two. Each of the last two has an outside investor.

| Issuers | Declared | To holding | To outsiders |
| --- | ---: | ---: | ---: |
| First three combined | 300 | 300 | 0 |
| Fourth | 100 | 70 | 30 |
| Fifth | 100 | 70 | 30 |
| Total, IDR million | 500 | 440 | 60 |

For the fourth issuer, a person owning 35% of the holding has an indirect interest of 24.5%. The issuer owes the holding 70 million gross and the outside investor 30 million gross. The person has no direct claim on that issuer.

If the holding separately declares 440 million and its shareholders own 35%, 25%, 20%, 15% and 5%, their gross entitlements are 154, 110, 88, 66 and 22 million. If it declares only 200 million, the first shareholder receives 70 million gross. Nothing is automatically passed up the chain.

## Set up and review

1. Assign **Dividend Officer** to preparers. Accounting administrators can also confirm registers, approve, post and reverse. Select the companies you are authorized to review. Register and resolution access follows the issuer, including on child rows.
2. In **Shareholder Registers**, enter the issuer, reference and effective date. Add each legal shareholder as a contact. For a group shareholder, also select the company and use its own contact or its linked trading partner. Leave the group company empty for outside investors. Enter the share of this distribution and any finance-approved withholding percentage. Verify the rates for this event before confirming.
3. **Confirm** locks the register. Shares must be positive and total exactly 100%. A holder can occur only once. To correct a mistake, an Accounting administrator chooses **Return to Draft**, corrects the register and confirms it again. This is possible while no resolution in review, approved or posted uses the register. Create a new effective date for later ownership or rate changes. A register cannot supersede the basis of an in-review, approved or posted distribution.
4. In **Dividend Resolutions**, enter the issuer and unique decision reference, gross amount, record date for ownership, declaration date for the journal and due date for payment. Select the general journal, retained earnings equity account, dividend liability and, if needed, a distinct current liability for withholding. Use the issuer's approved figures and recognition date.
5. **Calculate & Submit** snapshots the latest confirmed register effective on the record date. Review gross, withholding and net by direct holder. **Group Ownership** follows upstream registers as of that date. It combines multiple paths to the same holder, stops on cycles or missing registers and respects the reader's current company access. This indicative calculation uses gross amounts before withholding and can change if an upstream register is added. The direct snapshot stays fixed.
6. A different user with Accounting Administrator rights must approve. Return an unposted resolution to draft to recalculate. **Post** creates one journal entry. For 1,000 gross split 70/30 with 10% withholding on the second holder only, the entry debits equity 1,000 and credits the two holders 700 and 270 plus withholding payable 30. Repeating the action keeps the same journal entry.
7. Use **Posted Dividends** for the list or pivot of direct entitlements. Compare amounts within one currency. Intercompany entries in this list are gross legal flows, so adding the holding's own distribution to its subsidiaries' distributions can double-count economic interests. Use **Reverse** on the resolution for a traceable correcting entry. Review any settlements separately.

## Review several issuers together

In **Dividend Distribution**, choose the declaration period and the five subsidiaries. Select companies with the same currency. The two rows show gross, withholding and net for group and outside shareholders separately. Unfold a row by shareholder, then by issuer and resolution. The report counts posted resolutions only and excludes those subsequently reversed. Use the journal for historical period movements.

For the example above, the first row shows 440 million gross and the second 60 million gross. Run a separate selection for the holding when it distributes its own dividend.

## Scope and accounting policy

This workflow is for one pro-rata pool of cash entitlements. It assumes finance has verified the distributable amount, legal authorization, share rights and applicable withholding. No jurisdictional tax rules, preferred-share waterfalls, automatic bank transfers, recipient-side bookings or automatic consolidation eliminations are applied. A zero withholding rate means no withholding in the calculation.

Allocations use whole currency increments. Remaining increments go to the largest fractional remainders, breaking ties by contact ID. Withholding is rounded per legal holder using the accounting currency rules. Gross equals net plus withholding.

Group consolidation and shareholder entitlement answer different questions. Control, consolidation method and non-controlling interests can differ from the cash rights in a register. Keep those policies in Accounting's consolidation configuration. For background see [Oracle ownership management](https://docs.oracle.com/en/cloud/saas/financial-consolidation-cloud/agfcc/consolidation_manage_methods.html), [SAP group reporting](https://help.sap.com/docs/SAP_S4HANA_ON-PREMISE/4ebf1502064b406c964b0911adfb3f01/fae7b1e594024705a87853d6c333504a.html) and [Dynamics 365 consolidation and eliminations](https://learn.microsoft.com/en-us/dynamics365/finance/budgeting/consolidation-elimination-overview).
