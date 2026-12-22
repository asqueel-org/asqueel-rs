SELECT "t0"."id" AS "id",
"t0"."invoice_id" AS "invoice_id",
"t0"."product_id" AS "product_id",
"t0"."quantity" AS "quantity",
"t0"."tot_price" AS "tot_price",
( "t0"."tot_price" / NULLIF("t1"."total", 0) ) AS "share_of_invoice",
( CASE WHEN "t0"."quantity" < 10 THEN 'small' WHEN "t0"."quantity" < 30 THEN 'medium' ELSE 'large' END ) AS "quantity_band",
( EXISTS  ( SELECT 1 AS "_1"
 FROM "invc"."invc_invoice_row" AS "t0_t0"
       LEFT JOIN "invc"."invc_invoice" AS "t0_t1" ON (("t0_t0"."invoice_id")="t0_t1"."id")
WHERE ("t0_t1"."customer_id" = "t1"."customer_id" AND "t0_t0"."product_id" = "t0"."product_id" AND "t0_t1"."date" < :before) )  ) AS "repeat_purchase"
 FROM "invc"."invc_invoice_row" AS "t0"
       LEFT JOIN "invc"."invc_invoice" AS "t1" ON (("t0"."invoice_id")="t1"."id")
WHERE ("t1"."date" >= :before)
ORDER BY "t0"."id"
