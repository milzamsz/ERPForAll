# Product bundles

Use a pick-on-sale bundle when the warehouse should deliver the individual items. Use a prepacked bundle when the finished package has its own inventory balance.

| Operation | Pick on sale | Prepacked |
| --- | --- | --- |
| Catalog setup | Select **Combo** as the product type | Select **Goods**, **Track Inventory** and **Prepacked Bundle** |
| Customer choice | Fixed contents or one variant from each configured choice group | One fixed recipe per finished SKU |
| Warehouse availability | Complete sets of the selected inventory-tracked components, after reservations | Available finished units in the warehouse |
| Delivery or POS sale | Move the selected components | Move the finished SKU |
| Returns | Set **Bundle Returns** to whole packages or individual components | Return complete packages |

## Set up the catalog

1. In **Catalog → Products**, open the product and its **Isi Paket** tab. Add a row per component with a label, default variant and quantity per package. Use active goods variants. Each alternative must use the same inventory unit as its default.
2. For substitutions, define a group in **Catalog → Bundle Choices**, then assign it to the component. Set the surcharge per unit of the selected alternative.
3. Under **Bundle Pricing**, choose the bundle pricelist or the sum of the selected components. Surcharges apply on top. Pick-on-sale transactions allocate the selling price and discount across their contents so that taxes and returns use the appropriate component value. Set an explicit **Allocation Weight** for a component if its standalone price is unsuitable. When the share of a component cannot be divided evenly by its quantity, the last unit has its own invoice line with the difference, so the invoice adds up to the package price.
4. With Inventory installed, open **Check availability** on the product and select a warehouse. The form checks the default contents. Goods without inventory tracking do not limit the warehouse quantity.

When backorders split a complete package across deliveries, open **Return** on each delivery
and return the components that it shipped. Billing counts a whole-package return once all the
components for a set have come back. Individual component returns use their own quantities.

## Try the Jakarta examples

Load the Point of Sale retail demo and select the company that owns **Gerai Jakarta**. When adding the examples to an existing register, close its active shift before loading the demo so its assortment can be updated.

- **Paket Kantor** (`PAKET-KTR`) contains one keyboard and two mice for Rp420,000 before tax. Select the ergonomic mouse to add Rp35,000 per mouse. One upgraded package costs Rp490,000 before tax and promotions. Select **Choose components** on the quotation or scan the package in the web register. Confirming the quotation freezes the chosen contents for the order. Its delivery uses one keyboard and two of the selected mouse.
- **Hampers Siap Jual** (`HAMPER-JKT`) contains one coffee and one cup. In **Inventory → Operations → Bundle Assembly**, open the demo draft for three units and choose **Assemble**. The transfer consumes three coffees and three cups and produces three hampers. Their combined standard inventory value is Rp195,000. Sell a hamper for Rp110,000 before tax. To unpack unsold units, start **Disassemble** from the original completed assembly.

Physical assembly supports standard-cost items where the finished standard cost equals the sum of the component costs. Inventory rejects an assembly that requires a FIFO or average-cost posting. For lot- or serial-tracked components, assemble one package per document and assign a serial to the finished SKU. Disassembly can then restore the components recorded against that serial. The current web register sells stock that can be fulfilled without lot or serial entry.

The web register downloads the bundle configuration with the shift catalog. An offline sale retains the exact selected variants on replay. Other clients using the version 1 catalog continue to receive ordinary products. See the [web register contract](../addons/point_of_sale/README.md#product-bundles-in-the-web-register).
