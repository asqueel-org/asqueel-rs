SELECT "t0"."id" AS "id",
"t0"."account_name" AS "account_name",
 ( SELECT "t0_t0"."date" AS "date"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id")
ORDER BY "t0_t0"."date" ASC NULLS LAST, "t0_t0"."id" ASC NULLS LAST
LIMIT 1 )  AS first_invoice_date,
 ( SELECT "t0_t0"."id" AS "id"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id")
ORDER BY "t0_t0"."date" DESC NULLS LAST, "t0_t0"."id" DESC NULLS LAST
LIMIT 1 )  AS last_invoice_id,
 ( SELECT "t0_t0"."date" AS "date"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id")
ORDER BY "t0_t0"."date" DESC NULLS LAST, "t0_t0"."id" DESC NULLS LAST
LIMIT 1 )  AS last_invoice_date,
 ( SELECT "t0_t0"."total" AS "total"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id")
ORDER BY "t0_t0"."date" DESC NULLS LAST, "t0_t0"."id" DESC NULLS LAST
LIMIT 1 )  AS last_invoice_total,
 ( SELECT  ( SELECT "t0_t0_t0"."product_id" AS "product_id"
 FROM "invc"."invc_invoice_row" AS "t0_t0_t0"
WHERE ("t0_t0_t0"."invoice_id"="t0_t0"."id")
ORDER BY "t0_t0_t0"."quantity" DESC NULLS LAST, "t0_t0_t0"."id" DESC NULLS LAST
LIMIT 1 )  AS "_at_rows_at_max_quantity_product_id"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id")
ORDER BY "t0_t0"."date" DESC NULLS LAST, "t0_t0"."id" DESC NULLS LAST
LIMIT 1 )  AS top_row_product_id,
 ( SELECT  ( SELECT "t0_t0_t0"."quantity" AS "quantity"
 FROM "invc"."invc_invoice_row" AS "t0_t0_t0"
WHERE ("t0_t0_t0"."invoice_id"="t0_t0"."id")
ORDER BY "t0_t0_t0"."quantity" DESC NULLS LAST, "t0_t0_t0"."id" DESC NULLS LAST
LIMIT 1 )  AS "_at_rows_at_max_quantity_quantity"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id")
ORDER BY "t0_t0"."date" DESC NULLS LAST, "t0_t0"."id" DESC NULLS LAST
LIMIT 1 )  AS top_row_quantity
 FROM "invc"."invc_customer" AS "t0"
ORDER BY "t0"."id"
