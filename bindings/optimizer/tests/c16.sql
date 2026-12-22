SELECT "t0"."state" AS "state",
"t0"."id" AS "id",
"t0"."account_name" AS "account_name",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  AS n_invoices,
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  AS invoiced_total
 FROM "invc"."invc_customer" AS "t0"
WHERE ( ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  >= :minimum) AND ("t0"."state" = :env_current_invc_state)
ORDER BY  ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  DESC, "t0"."id"
LIMIT 20
