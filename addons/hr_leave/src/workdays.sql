-- Civil days are measured in the assigned work schedule's timezone. A shift overrides
-- the weekly pattern on every day it overlaps, including the day after a night shift.
WITH person AS (
    SELECT e.id, e.company_id, e.work_schedule_id, e.work_location_id,
           COALESCE(NULLIF(s.tz,''),NULLIF(e.tz,''),c.tz) AS zone,
           EXISTS (SELECT 1 FROM hr_leave_interval i WHERE i.schedule_id=e.work_schedule_id) AS configured
      FROM hr_employee e JOIN res_company c ON c.id=e.company_id
      LEFT JOIN hr_work_schedule s ON s.id=e.work_schedule_id
     WHERE e.id=$1 AND e.company_id=$2
), days AS (
    SELECT p.*, d::date AS day, d AT TIME ZONE zone AS midnight,
           (d + interval '1 day') AT TIME ZONE zone AS next_midnight
      FROM person p CROSS JOIN LATERAL (
          SELECT instant AS d FROM generate_series($3::date::timestamp,$4::date::timestamp,interval '1 day') instant WHERE NOT $7::boolean
          UNION ALL
          SELECT DISTINCT h.day::timestamp FROM hr_leave_holiday h WHERE $7::boolean AND h.company_id=p.company_id
              AND h.type_id IS NOT NULL AND h.day BETWEEN $3 AND $4 AND (h.location_id IS NULL OR h.location_id=p.work_location_id)
      ) dates
), working AS (
    SELECT d.*, h.id AS holiday_id, h.name AS holiday, h.type_id AS deduct_id,
           sh.segments AS shifts, wk.segments AS pattern,
           floor(extract(epoch FROM ((day + $5::integer * interval '1 minute') AT TIME ZONE zone))/60)::bigint AS requested_start,
           floor(extract(epoch FROM ((day + $6::integer * interval '1 minute') AT TIME ZONE zone))/60)::bigint AS requested_end
      FROM days d
      LEFT JOIN LATERAL (
         SELECT h.id,h.name,h.type_id FROM hr_leave_holiday h
          WHERE h.company_id=d.company_id AND h.day=d.day
            AND (h.location_id IS NULL OR h.location_id=d.work_location_id)
          ORDER BY (h.kind='national') DESC,(h.location_id IS NOT NULL) DESC,h.id LIMIT 1
      ) h ON true
      LEFT JOIN LATERAL (
         SELECT jsonb_agg(jsonb_build_array(
             floor(extract(epoch FROM greatest(s.start_at AT TIME ZONE 'UTC',midnight))/60)::bigint,
             floor(extract(epoch FROM least(s.end_at AT TIME ZONE 'UTC',next_midnight))/60)::bigint
         ) ORDER BY s.start_at) AS segments FROM hr_employee_shift s WHERE s.employee_id=d.id
         AND s.start_at < (next_midnight AT TIME ZONE 'UTC') AND s.end_at > (midnight AT TIME ZONE 'UTC')
      ) sh ON true
      LEFT JOIN LATERAL (
         SELECT jsonb_agg(jsonb_build_array(
             floor(extract(epoch FROM ((day+i.start_minute*interval '1 minute') AT TIME ZONE zone))/60)::bigint,
             floor(extract(epoch FROM ((day+i.end_minute*interval '1 minute') AT TIME ZONE zone))/60)::bigint
         ) ORDER BY i.start_minute) AS segments FROM hr_leave_interval i WHERE i.schedule_id=d.work_schedule_id
            AND i.weekday=extract(isodow FROM d.day)
      ) wk ON true
)
SELECT day, configured OR shifts IS NOT NULL, holiday, deduct_id::bigint, COALESCE(shifts,pattern,'[]'::jsonb),
       requested_start, requested_end, holiday_id::bigint
FROM working WHERE (NOT $7::boolean OR deduct_id IS NOT NULL) ORDER BY day
