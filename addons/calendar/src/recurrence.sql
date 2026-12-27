-- A month or a year moves only the start: PostgreSQL clamps it to the last day of a short month,
-- and the end follows at the length of the first occurrence.
WITH pattern AS (
  SELECT $1::text::timestamp AS start_at, $2::text::timestamp AS end_at, $3::text AS zone,
    CASE $4::text WHEN 'daily' THEN interval '1 day' WHEN 'weekly' THEN interval '7 days'
      WHEN 'monthly' THEN interval '1 month' WHEN 'yearly' THEN interval '1 year' ELSE interval '0' END AS step
), civil AS (
  SELECT *, (start_at AT TIME ZONE 'UTC') AT TIME ZONE zone AS local_start,
    ((end_at AT TIME ZONE 'UTC') AT TIME ZONE zone) - ((start_at AT TIME ZONE 'UTC') AT TIME ZONE zone) AS length
  FROM pattern
)
SELECT to_char(CASE WHEN n=0 THEN start_at ELSE
    ((local_start + step*n) AT TIME ZONE zone) AT TIME ZONE 'UTC' END,'YYYY-MM-DD HH24:MI:SS'),
  to_char(CASE WHEN n=0 THEN end_at ELSE
    ((local_start + step*n + length) AT TIME ZONE zone) AT TIME ZONE 'UTC' END,'YYYY-MM-DD HH24:MI:SS')
FROM civil CROSS JOIN generate_series(0,$5::bigint-1) n ORDER BY n
