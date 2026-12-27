-- Only the customer-visible offer is returned. Its revision detects changes between review and acceptance.
WITH offer AS (
    SELECT jsonb_build_object(
        'id',o.id,'name',o.name,'state',o.state,'currency',c.name,
        'untaxed',o.amount_untaxed::text,'tax',o.amount_tax::text,'total',o.amount_total::text,
        'valid_until',o.validity_date,'expired',COALESCE(o.validity_date < (now() AT TIME ZONE COALESCE(NULLIF(co.tz,''),'UTC'))::date,false),
        'locked',COALESCE(o.locked,false),'require_payment',COALESCE(o.require_payment,false),
        'payment_terms',pt.name->>'en_US',
        'signed_by',o.signed_by,'signed_on',o.signed_on,'terms',COALESCE(o.note,''),
        'lines',COALESCE((SELECT jsonb_agg(jsonb_build_object('description',l.name,
           'kind',l.display_type,'quantity',l.product_uom_qty::text,
           'unit',u.name->>'en_US','unit_price',l.price_unit::text,'discount',l.discount::text,
           'total',l.price_total::text) ORDER BY l.sequence,l.id)
           FROM sale_order_line l LEFT JOIN uom_uom u ON u.id=l.product_uom_id
           WHERE l.order_id=o.id),'[]'::jsonb)
    ) AS body
    FROM sale_order o JOIN res_currency c ON c.id=o.currency_id JOIN res_company co ON co.id=o.company_id
    LEFT JOIN account_payment_term pt ON pt.id=o.payment_term_id
    WHERE o.company_id=$1 AND o.partner_id=$2 AND o.id=$3 AND o.require_signature
      AND (o.state='sent' OR (o.state='sale' AND o.signed_on IS NOT NULL))
)
SELECT body || jsonb_build_object('revision',md5(body::text)) FROM offer
