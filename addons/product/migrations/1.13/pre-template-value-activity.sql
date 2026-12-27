-- A value taken off a product is archived while a variant still has it. The stored ones are in use.
ALTER TABLE product_template_attribute_value ADD COLUMN IF NOT EXISTS active boolean;
UPDATE product_template_attribute_value SET active = true WHERE active IS NULL;
