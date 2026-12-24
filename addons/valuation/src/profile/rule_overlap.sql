SELECT 1
  FROM stock_posting_rule r
  JOIN stock_posting_rule other_rule ON other_rule.book_id=r.book_id
   AND other_rule.id<>r.id AND other_rule.published AND NOT COALESCE(other_rule.retired_vendor_bill,false)
   AND ROW(r.variant_id,r.template_id,r.category_id,r.class_id,r.loss_location_id,r.site_id,r.event)
       IS NOT DISTINCT FROM
       ROW(other_rule.variant_id,other_rule.template_id,other_rule.category_id,other_rule.class_id,other_rule.loss_location_id,other_rule.site_id,other_rule.event)
   AND daterange(other_rule.effective_from,other_rule.effective_to,'[]') && daterange(r.effective_from,r.effective_to,'[]')
 WHERE r.id=$1 LIMIT 1
