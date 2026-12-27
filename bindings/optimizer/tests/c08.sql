SELECT "t0"."state" AS "state",
"t0"."customer_type_code" AS "customer_type_code",
"t0"."segment" AS "segment",
COUNT(*) AS n_customers,
SUM("t0"."sales") AS revenue
 FROM (SELECT "t0"."state" AS "state",
"t0"."customer_type_code" AS "customer_type_code",
COALESCE("t0"."sales_2025",0) AS sales,
CASE WHEN "t0"."n_2024" > 0 THEN 'returning'
                WHEN "t0"."first_date" < :read2_start THEN 'reactivated'
                ELSE 'new' END AS segment
 FROM (SELECT "t0"."state" AS "state",
"t0"."customer_type_code" AS "customer_type_code",
 ( SELECT MIN("t0_t0"."date") AS "MIN__date_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  AS first_date,
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2024)) )  AS "n_2024",
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2024)) )  AS "sales_2024",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2025)) )  AS "n_2025",
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2025)) )  AS "sales_2025"
 FROM "invc"."invc_customer" AS "t0") AS "t0"
WHERE "t0"."n_2025" > 0) AS "t0"
GROUP BY "t0"."state", "t0"."customer_type_code", "t0"."segment"
ORDER BY "t0"."state", "t0"."customer_type_code", "t0"."segment"