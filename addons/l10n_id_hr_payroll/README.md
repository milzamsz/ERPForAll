# Indonesian payroll

[ERPForAll](https://erfora.org/id/) · [Panduan pengguna](https://indoerp.github.io/ERPForAll/id/next/user/operations-guide/)

Start with the [payroll workflow](../../docs/payroll.md) and check the company localization. The [setup wizard](../../docs/install.md#choose-your-starting-applications) can provision Employees. Install the Indonesian payroll addon separately.

Install `l10n_id_hr_payroll`, select an IDR company, create an empty salary structure, and choose **Install Indonesian salary rules**. On each employee contract select the structure, tax recipient, PTKP at the start of the tax year, continuous employment start, fixed allowance, BPJS enrolments and JKK risk class. A dated salary revision can have its own effective start. Set the actual end of employment separately for the final tax reconciliation. Set the applicable UMK or UMP for each JKN participant.

## Payroll inputs

| Input | Meaning |
| --- | --- |
| `ID_VARIABLE` | Taxable cash allowances, commissions, bonuses and similar additional earnings. |
| `ID_REIMBURSE` | Documented non-taxable expense reimbursement paid to the employee. |
| `ID_ZAKAT` | Deductible religious contribution withheld and remitted through the employer. Enter the positive amount. |
| `ID_BPJS_WAGE` | Reportable monthly wage override. The standard basis is contractual monthly wage plus fixed allowance. The closing regular segment of the calendar month or employment collects BPJS. |
| `ID_OT_WEEKDAY_DD`, `ID_OT_HOLIDAY5_DD`, `ID_OT_HOLIDAY6_DD`, `ID_OT_SHORT6_DD` | Minutes on calendar day DD. Select one classification per day according to the employee's work schedule. Holiday codes distinguish five-day, six-day and shortest six-day workdays. The wage base defaults to monthly basic pay and fixed allowances. Supply `ID_MONTHLY_TOTAL_WAGE` when remuneration includes variable allowances so the 75% minimum can apply, and `ID_OVERTIME_BASE` for an agreed higher base. The 18-hour ordinary-week limit is checked within each contract segment. Check attendance crossing payroll cutoffs when approving overtime. |
| `ID_SERVICE_WAGE`, `ID_SERVICE_MONTHS_MILLI` | Override the approved wage basis or tenure for THR or PKWT. A value of 6500 means 6.5 months. For daily or piece-paid workers use the statutory average wage in `ID_SERVICE_WAGE`. For THR choose the Holiday allowance batch and set its ending date to the entitlement date. Use the eligible workers' structure or set `ID_THR_ELIGIBLE=0` for workers whose holiday is paid in another batch. Professionals are excluded. |
| `ID_PKWT_DUE` | Set to 1 on the batch that pays fixed-term compensation. Enter the current fixed-term agreement start date. A completed calendar year through the contract's final day earns a full month. |
| `ID_PKWT_TAX_TREATMENT`, `ID_PRIOR_SEVERANCE` | For an actual PKWT payment the payroll operator must classify the event. Value 1 includes the payment in ordinary taxable wages. Value 2 selects the PP 68/2009 final severance schedule for eligible payments made within two calendar years and requires confirmed earlier installments for the same entitlement, including explicit zero. `ID_PPH21_FINAL` is withheld separately and excluded from annual employee income. File the separate final withholding certificate for that payment. |
| `ID_PAY_DAYS` | Number of days covered by a non-monthly temporary worker's payment for daily TER or progressive withholding. |

Employer JKN, JKK and JKM enter the employee's taxable gross. Employee JHT, JP and eligible religious contributions enter the annual deductions. JKP is informational and financed by government funding and recomposition. When mapping payroll accounts, distinguish employee withholding, employer expense, and informational totals.

## Withholding and effective periods

Ordinary domestic private-sector employee payroll supports TER A, B and C from January 2024. The closing month of employment or December uses annual progressive rates, the PTKP status, deductible contributions, the job expense cap and approved year-to-date withholding. Earlier approvals in the same month participate in TER, including THR. The closing result may be a refund. Monthly temporary, non-monthly temporary and domestic professional payments use their own withholding basis. Use separately reviewed rules for nonresident treaty withholding, changes in Indonesian tax residency, second-employer aggregation, government-borne incentives and special-sector contribution relief.

With Payroll History installed, final reconciliation includes verified, approved historical slips for the same company, employee and tax year. Monthly TER also requires reconciled prior amounts from the same month. Historical rows without verified tax bases block these calculations. A payroll manager can review the signed amounts and record the supporting evidence on each historical slip. Computation uses the latest accepted decision for that employee and employer. A regenerated declaration uses the revision recorded on the approved payroll. If a worker uses two salary structures in a period, approve the structures in chronological order so later slips include earlier withholding.

| Rule | Published basis |
| --- | --- |
| TER schedules, daily rates, recipients, last-period tax | [PP 58/2023 and annexes](https://peraturan.go.id/id/pp-no-58-tahun-2023), [PMK 168/2023](https://jdih.kemenkeu.go.id/dok/pmk-168-tahun-2023/summary) |
| JKN for employed private-sector participants | [Perpres 64/2020](https://peraturan.go.id/id/perpres-no-64-tahun-2020), [Perpres 59/2024](https://peraturan.go.id/id/perpres-no-59-tahun-2024) |
| JHT, JKK, JKM and JP contributions | [BPJS Ketenagakerjaan, Penerima Upah](https://www.bpjsketenagakerjaan.go.id/penerima-upah.html), [PP 45/2015](https://peraturan.go.id/id/pp-no-45-tahun-2015) |
| JP monthly ceiling | March 2023 Rp9,559,600, March 2024 Rp10,042,300, March 2025 Rp10,547,400, March 2026 Rp11,086,300. The following March needs a new published amount. [BPJS notice B/1226/022026](https://494075.fs1.hubspotusercontent-na1.net/hubfs/494075/compliance-portal/notification-number-b1226022026.pdf) |
| JKP, original 0.46% and revised 0.36% | [PP 37/2021](https://peraturan.go.id/id/pp-no-37-tahun-2021), [PP 6/2025](https://peraturan.go.id/id/pp-no-6-tahun-2025) |
| THR, PKWT and overtime | [Permenaker 6/2016](https://www.peraturan.go.id/files/bn375-2016.pdf), [PP 35/2021](https://peraturan.go.id/id/pp-no-35-tahun-2021), [UU 27/2026](https://jdih.kemnaker.go.id/peraturan/detail/3126/undang-undang-nomor-27-tahun-2026) |
| Final lump-sum severance withholding | [PP 68/2009](https://www.pajak.go.id/id/peraturan/DVd7WmZdOM-68-tahun-2009) |

## Declarations

From an approved batch a payroll manager can choose **Indonesian declaration**. The temporary file is attached to the protected wizard. Provide a 16-digit employer TIN, 22-digit place-of-business NITKU, withholding date and recipient TIN. BPMP covers ordinary employee months, BPA1 covers their final month and BP21 covers the configured temporary workers and professionals. Use the job on the contract or set the employee's `Position` in the supplementary JSON. Keys in that object are employee IDs. Use the rupiah fields shown in the [DJP templates](https://www.pajak.go.id/id/kenali-coretax/spt-tahunan/template-xml).

The calculation details on each payslip line preserve the statutory revision, source, contribution basis and applicable rates. The tax line records the monthly TER category or the annual PTKP, taxable income, deductions and prior withholding. Eligibility and tax status for declarations come from the approved calculation.

For BPA1 provide annual integer amounts for `SalaryPensionJhtTht`, `IncomeTaxBenefit`, `OtherBenefit`, `Honorarium`, `InsurancePaidByEmployer`, `Natura`, `TantiemBonusThr`, `PensionContributionJhtThtFee` and `Zakat`. Their sums must match approved payroll and verified imported amounts. BP21 requires the recipient's place-of-business ID and reference-document fields, and the relevant official object code and percentage for each non-monthly recipient. Multi-band non-monthly payments require separate filing if one BP21 row cannot reproduce the withholding. Validate the generated XML in the employer's Coretax environment before submission. [BPMP XML](https://www.pajak.go.id/media/bpmp-043e3dc2) · [BPA1 XML](https://www.pajak.go.id/media/bpa1-9e30156d) · [BP21 XML](https://www.pajak.go.id/media/bp21-685e38ad)

SIPP and e-Dabu exports are draft UTF-8 wage worksheets using an assumed layout. SIPP columns are NPP, KPJ, period and reported wage. e-Dabu columns are employer BU code, participant card number, period and reported wage. Enter participants' registration numbers on their contracts. Match the columns to the authenticated employer portal's current template before upload.
