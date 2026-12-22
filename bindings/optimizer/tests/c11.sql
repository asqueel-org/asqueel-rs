SELECT "t0"."id" AS "id",
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND ("t0_t0"."total" > ((  ( SELECT AVG("t0_t0"."total") AS "AVG__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  )))) )  AS n_large,
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND ("t0_t0"."total" > ((  ( SELECT AVG("t0_t0"."total") AS "AVG__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  )))) )  AS total_large,
 ( SELECT COUNT(*) AS "COUNT___"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND ("t0_t0"."total" > ((  ( SELECT AVG("t0_t0"."total") AS "AVG__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  ))) AND ("t0_t0"."date" >= '2025-01-01')) )  AS n_large_2025,
 ( SELECT SUM("t0_t0"."total") AS "SUM__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE (("t0_t0"."customer_id"="t0"."id") AND ("t0_t0"."total" > ((  ( SELECT AVG("t0_t0"."total") AS "AVG__total_"
 FROM "invc"."invc_invoice" AS "t0_t0"
WHERE ("t0_t0"."customer_id"="t0"."id") )  ))) AND ("t0_t0"."date" >= '2025-01-01')) )  AS total_large_2025
 FROM "invc"."invc_customer" AS "t0"
ORDER BY "t0"."id"
