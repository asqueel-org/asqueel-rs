SELECT "t0"."id" AS "id",
"t0"."inv_number" AS "inv_number",
"t0"."customer_id" AS "customer_id",
"t0"."date" AS "date",
"t0"."total" AS "total",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id" = ("t0"."customer_id") AND "t0_t0"."date" >= ("t0"."date" - 90) AND "t0_t0"."date" < ("t0"."date"))) )  AS prev90_n,
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id" = ("t0"."customer_id") AND "t0_t0"."date" >= ("t0"."date" - 90) AND "t0_t0"."date" < ("t0"."date"))) )  AS prev90_total
 FROM "invc"."invc_invoice" AS "t0"
WHERE ("t0"."date" >= :start)
ORDER BY "t0"."id"
