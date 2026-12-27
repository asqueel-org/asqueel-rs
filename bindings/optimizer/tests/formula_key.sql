SELECT "t0"."id" AS "id",
"t0"."account_name" AS "account_name",
(  ( SELECT "t0_t0"."product_id" AS "product_id"
 FROM "invc"."invc_invoice_row" AS "t0_t0"
       LEFT JOIN "invc"."invc_invoice" AS "t0_t1" ON (("t0_t0"."invoice_id")="t0_t1"."id")
WHERE ("t0_t1"."customer_id"="t0"."id")
GROUP BY "t0_t0"."product_id"
ORDER BY SUM("t0_t0"."tot_price") DESC, "t0_t0"."product_id"
LIMIT 1 )  ) AS "best_product_id",
"t1"."description" AS "_at_best_product_id_description"
 FROM "invc"."invc_customer" AS "t0"
       LEFT JOIN "invc"."invc_product" AS "t1" ON (((  ( SELECT "t0_t0"."product_id" AS "product_id"
 FROM "invc"."invc_invoice_row" AS "t0_t0"
       LEFT JOIN "invc"."invc_invoice" AS "t0_t1" ON (("t0_t0"."invoice_id")="t0_t1"."id")
WHERE ("t0_t1"."customer_id"="t0"."id")
GROUP BY "t0_t0"."product_id"
ORDER BY SUM("t0_t0"."tot_price") DESC, "t0_t0"."product_id"
LIMIT 1 )  ))="t1"."id")
ORDER BY "t0"."id"