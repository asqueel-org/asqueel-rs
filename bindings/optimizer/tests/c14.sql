SELECT "t0"."product_id" AS "product_id",
"t1"."description" AS description,
"t0"."previous_total" AS "previous_total",
"t0"."current_total" AS "current_total",
"t0"."lost" AS "lost",
"t0"."retained" AS "retained",
"t0"."gained" AS "gained",
"t0"."current_total" - "t0"."previous_total" AS delta
 FROM (SELECT "t0"."product_id" AS "product_id",
COALESCE(SUM("t0"."sales_2024"), 0) AS previous_total,
COALESCE(SUM("t0"."sales_2025"), 0) AS current_total,
COALESCE(-SUM("t0"."sales_2024") FILTER (WHERE "t0"."sales_2025" IS NULL), 0) AS lost,
COALESCE(SUM("t0"."sales_2025" - "t0"."sales_2024"), 0) AS retained,
COALESCE(SUM("t0"."sales_2025") FILTER (WHERE "t0"."sales_2024" IS NULL), 0) AS gained
 FROM (SELECT DISTINCT "t0"."product_id" AS "product_id",
"t1"."customer_id" AS "buyer",
 ( SELECT SUM(( COALESCE("t0_t0"."tot_price",0) )) AS "SUM__amount_"
 FROM "invc"."invc_invoice_row" AS "t0_t0"
       LEFT JOIN "invc"."invc_invoice" AS "t0_t1" ON (("t0_t0"."invoice_id")="t0_t1"."id")
WHERE ((("t0_t0"."product_id"=("t0"."product_id") AND "t0_t1"."customer_id"=("t1"."customer_id"))) AND (EXTRACT(YEAR FROM "t0_t1"."date") = 2024)) )  AS "sales_2024",
 ( SELECT SUM(( COALESCE("t0_t0"."tot_price",0) )) AS "SUM__amount_"
 FROM "invc"."invc_invoice_row" AS "t0_t0"
       LEFT JOIN "invc"."invc_invoice" AS "t0_t1" ON (("t0_t0"."invoice_id")="t0_t1"."id")
WHERE ((("t0_t0"."product_id"=("t0"."product_id") AND "t0_t1"."customer_id"=("t1"."customer_id"))) AND (EXTRACT(YEAR FROM "t0_t1"."date") = 2025)) )  AS "sales_2025"
 FROM "invc"."invc_invoice_row" AS "t0"
       LEFT JOIN "invc"."invc_invoice" AS "t1" ON (("t0"."invoice_id")="t1"."id")
WHERE ("t0"."product_id" IS NOT NULL AND "t1"."customer_id" IS NOT NULL AND EXTRACT(YEAR FROM "t1"."date") IN (2024,2025))) AS "t0"
GROUP BY "t0"."product_id") AS "t0"
       LEFT JOIN "invc"."invc_product" AS "t1" ON ("t0"."product_id" = "t1"."id")
WHERE "t0"."current_total" < "t0"."previous_total"
ORDER BY delta, "t0"."product_id"
LIMIT 20