-- A price rule without a minimum quantity applied from zero. The column is required now.
UPDATE product_pricelist_item SET min_quantity = 0 WHERE min_quantity IS NULL;
