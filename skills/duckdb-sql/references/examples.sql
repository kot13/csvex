-- DuckDB examples for CSV Explorer. Replace "ds_sales" and column names with
-- the real dataset and columns from describe_dataset.

-- 1. Filter and sort a small page.
SELECT "region", "amount", "created_at"
FROM "ds_sales"
WHERE "amount" >= 100
ORDER BY "created_at" DESC
LIMIT 20;

-- 2. Group and aggregate.
SELECT "region",
       count(*) AS orders,
       sum("amount") AS total,
       avg("amount") AS average
FROM "ds_sales"
GROUP BY "region"
ORDER BY total DESC;

-- 3. Time buckets.
SELECT date_trunc('month', "created_at") AS month,
       count(*) AS orders,
       sum("amount") AS total
FROM "ds_sales"
GROUP BY month
ORDER BY month;

-- 4. Window function with QUALIFY.
SELECT "customer_id", "created_at", "amount",
       row_number() OVER (
           PARTITION BY "customer_id" ORDER BY "created_at" DESC
       ) AS rn
FROM "ds_sales"
QUALIFY rn = 1;

-- 5. Safe casting and null handling.
SELECT "order_id",
       TRY_CAST("amount" AS DECIMAL(18, 2)) AS amount,
       CASE WHEN "region" IS NULL THEN 'unknown' ELSE "region" END AS region
FROM "ds_sales"
WHERE "amount" IS NOT NULL;

-- 6. Compare two datasets on a key.
SELECT coalesce(a."customer_id", b."customer_id") AS customer_id,
       a."total" AS old_total,
       b."total" AS new_total,
       a."total" IS DISTINCT FROM b."total" AS changed
FROM "ds_old" AS a
FULL OUTER JOIN "ds_new" AS b USING ("customer_id");

-- 7. Duplicate keys.
SELECT "customer_id", count(*) AS copies
FROM "ds_sales"
GROUP BY "customer_id"
HAVING count(*) > 1
ORDER BY copies DESC;

-- 8. Pivot categories into columns.
PIVOT "ds_sales"
ON "region"
USING sum("amount")
GROUP BY "month";

-- 9. Compare rows with a semi join.
SELECT *
FROM "ds_new" AS n
WHERE NOT EXISTS (
    SELECT 1 FROM "ds_old" AS o WHERE o."id" = n."id"
);

-- 10. Read another CSV directly when the user asks to compare files.
SELECT *
FROM read_csv_auto('/absolute/path/to/other.csv', header = true)
LIMIT 20;

-- 11. Approximate unique count.
SELECT approx_count_distinct("customer_id") AS customers
FROM "ds_sales";

-- 12. Row counts before an expensive join.
SELECT (SELECT count(*) FROM "ds_old") AS old_rows,
       (SELECT count(*) FROM "ds_new") AS new_rows;
