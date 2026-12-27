---
schema: 1
id: user/pos-promotions-and-membership
title: "Promotions, Member Cards, Rewards, and Vouchers"
description: "Design versioned promotion campaigns and offers, test pricing with Simulate a Basket, manage member cards, point ledgers, reward catalogs, vouchers, and reconcile network settlements."
audience: "functional"
kind: "task"
module: "promotion"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Promotions, Member Cards, Rewards, and Vouchers

The **Promotion Manager** (`promotion`) and **Membership** (`membership`) addons integrate directly with **Point of Sale** so retail teams can run controlled, versioned discount campaigns alongside customer loyalty programs, point redemptions, vouchers, and multi-store network settlements.

<a id="before-starting"></a>
## Prerequisites and Roles

* **Promotion Roles**:
  * **Promotion User (`promotion.group_promotion_user`)**: Evaluates active promotions during checkout (inherited automatically by **Cashier**).
  * **Promotion Manager (`promotion.group_promotion_manager`)**: Creates and activates **Campaigns**, **Offers**, and **Product Tags**, runs **Simulate a Basket**, and reviews **Redemptions** and **Promotion Usage** reports (inherited by **Retail Manager**).
* **Membership Roles**:
  * **Membership Operator (`membership.group_member_operator`)**: Looks up **Member Cards**, **Vouchers**, **Point Ledger**, and **Rewards Redeemed** (inherited by **Cashier**).
  * **Member Services Desk (`membership.group_member_service`)**: Processes point redemptions via **Membership → Redeem Points**.
  * **Membership Manager (`membership.group_member_manager`)**: Configures **Programs**, **Member Types**, **Reward Catalog**, **Program Accounting**, and reviews **Network Settlements** (inherited by **Retail Manager**).

<a id="promotion-campaigns-and-offers"></a>
## Configuring Promotion Campaigns, Offers, and Product Tags

Open **Point of Sale → More → Promotions** as a **Promotion Manager** (or **Retail Manager**):

1. **Product Tags** (**Promotions → Product Tags**): Group eligible products with promotional tags so offers can target curated assortments cleanly without editing product categories.
2. **Campaigns** (**Promotions → Campaigns**): Create a campaign scoped to a **Company**, optional **Store codes** (for example, `JKT-01` or `NN-DEMO-01`), **Starts on**, **Ends on**, and **Enabled** flag.
3. **Offers** (**Promotions → Offers**): Define versioned pricing rules inside a campaign—such as percentage discounts, fixed price-offs, bundle/buy-more rewards, promo code triggers, and redemption **Quotas**—so active promotions evaluate deterministically at the register.

![Promotion Campaigns define company scope, store codes, active validity windows, and enabled status for retail pricing rules.](../assets/user-manual/pos/pos-promotions-campaigns.webp)

<a id="basket-simulation-and-usage"></a>
## Simulating Baskets and Auditing Promotion Redemptions

1. Open **Point of Sale → More → Promotions → Simulate a Basket** before launching a campaign to test sample product quantities, store codes, member eligibility, and promo codes without posting live transactions.
2. Inspect which offers apply, how discounts stack or prioritize, and the resulting net basket total.
3. After launch, track every applied discount under **Promotions → Redemptions** and evaluate campaign ROI under **Point of Sale → Reporting → Promotion Usage**.

<a id="member-cards-points-and-vouchers"></a>
## Managing Member Cards, Points, and Vouchers

Access membership operations from the standalone **Membership** app or from **Point of Sale → More → Membership**:

1. **Member Cards** (**Membership → Member Cards**): Issue and search member cards showing **Card Number**, **Contact**, **Contact Phone**, **Membership Type**, **Program**, current **Point Balance**, and **Active** status. To replace a lost card, the **Member Services Desk** types the new number over the old one: points, history and vouchers stay, and the old number stops working. The **Contact** and **Program** can change only while the card has no transactions. A receipt can still be returned after its card or program was archived; the points come off the card.
2. **Point Ledger** (**Membership → Member Ledger** or **Point of Sale → Membership → Point Ledger**): Audit every point accrual, adjustment, expiration, and redemption posted to a member's account.
3. **Redeem Points & Reward Catalog**: Customer service staff open **Membership → Redeem Points** to exchange accrued points for items or discount rewards defined in **Membership → Reward Catalog** (and **Point of Sale → Configuration → Membership Rewards**). Open the entry under **Membership → Redemptions** to prepare a gift delivery, also again after the warehouse cancelled it. **Cancel redemption** gives the points and reward units back once. It is available while a voucher is unused and a gift has no open or completed delivery, and until the points expire at year end. Lottery coupons cannot be taken back.
4. **Vouchers** (**Membership → Vouchers**): Track issued gift or reward vouchers, validity dates, and redemption status. Cashiers can scan or enter a **Card** or **Voucher** directly on the POS Terminal checkout screen. With the membership service role they also exchange points for a voucher there: attach the member card, enter the points under **Redeem Points** and click **Redeem Voucher**. The terminal shows the voucher's code, value and last day, ready to print for the customer.

![Member Cards display card numbers, linked contacts, membership types, loyalty programs, live point balances, and active status.](../assets/user-manual/pos/pos-membership-cards.webp)

<a id="programs-rewards-and-settlements"></a>
## Membership Programs, Accounting, and Network Settlements

Membership Managers configure loyalty governance under **Membership → Configuration** (and **Point of Sale → Configuration**):

* **Programs** and **Member Types**: Define loyalty programs, point earning rules, tiers, and member categories.
* **Program Accounting**: Map point liability, voucher clearing, and redemption expense accounts so loyalty activity reconciles cleanly with Accounting.
* **Network Settlements** (**Membership → Settlements** or **Point of Sale → Membership → Network Settlements**): When member cards or vouchers are earned in one store/entity and redeemed in another, run settlement checks against the program operator to clear inter-store balances accurately. Every member receipt adds a settlement. **Membership → Post Settlements** posts all open ones of a company up to a date, 200 at a time; it needs **Membership Manager** and accounting manager rights.

<a id="troubleshooting"></a>
## Troubleshooting Promotions and Membership

* **Promo Code Did Not Apply at Checkout**: Run **Promotions → Simulate a Basket** with the same store code and products, and verify the parent **Campaign** is **Enabled**, within its **Starts on / Ends on** dates, and matches the register's store code.
* **Member Card Not Found on Terminal**: Confirm the card is **Active** under **Member Cards** and belongs to a program enabled for the active company.
* **Cannot Access Settlements or Program Accounting**: Verify your account holds **Membership Manager** (`membership.group_member_manager`) or **Retail Manager** (`point_of_sale.group_manager`).
