SELECT "t0"."id" AS "id",
"t0"."account_name" AS "account_name",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2022)) )  AS "n_2022",
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2022)) )  AS "total_2022",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2023)) )  AS "n_2023",
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2023)) )  AS "total_2023",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2024)) )  AS "n_2024",
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2024)) )  AS "total_2024",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2025)) )  AS "n_2025",
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND (EXTRACT(YEAR FROM "t0_t0"."date") = 2025)) )  AS "total_2025"
 FROM "invc"."invc_customer" AS "t0"
ORDER BY "t0"."id"
