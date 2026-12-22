SELECT "t0"."id" AS "id",
"t0"."account_name" AS "account_name",
( SELECT "t0_q_d0"."product_id" AS "product_id"
 FROM (SELECT "t0_q0"."product_id" AS "product_id",
SUM("t0_q0"."quantity") AS units,
SUM("t0_q0"."tot_price") AS revenue
 FROM "invc"."invc_invoice_row" AS "t0_q0"
       LEFT JOIN "invc"."invc_invoice" AS "t0_q1" ON (("t0_q0"."invoice_id")="t0_q1"."id")
WHERE ("t0_q1"."customer_id"=("t0"."id"))
GROUP BY "t0_q0"."product_id") AS "t0_q_d0"
ORDER BY "t0_q_d0"."revenue" DESC NULLS LAST, "t0_q_d0"."product_id" ASC NULLS LAST
LIMIT 1 ) AS "_at_top_product_product_id",
( SELECT "t0_q_d1"."description" AS "_at_product_id_description"
 FROM (SELECT "t0_q0"."product_id" AS "product_id",
SUM("t0_q0"."quantity") AS units,
SUM("t0_q0"."tot_price") AS revenue
 FROM "invc"."invc_invoice_row" AS "t0_q0"
       LEFT JOIN "invc"."invc_invoice" AS "t0_q1" ON (("t0_q0"."invoice_id")="t0_q1"."id")
WHERE ("t0_q1"."customer_id"=("t0"."id"))
GROUP BY "t0_q0"."product_id") AS "t0_q_d0"
       LEFT JOIN "invc"."invc_product" AS "t0_q_d1" ON ("t0_q_d0"."product_id" = "t0_q_d1"."id")
ORDER BY "t0_q_d0"."revenue" DESC NULLS LAST, "t0_q_d0"."product_id" ASC NULLS LAST
LIMIT 1 ) AS "_at_top_product_at_product_id_description"
 FROM "invc"."invc_customer" AS "t0"
ORDER BY "t0"."id"
