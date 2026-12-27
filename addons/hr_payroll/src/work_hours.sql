-- Calculate local calendar days touched by a shift, clipping both attendance and approved
-- leave to the eligible contract period. Only totals for previously authorized contracts leave SQL.
WITH periods AS (
    SELECT v.id, v.employee_id, greatest(v.date_start, $3::date) AS first,
           least(coalesce(v.date_end,$4::date),$4::date) AS last, coalesce(v.work_schedule_id, e.work_schedule_id) AS schedule, e.work_location_id, coalesce(ws.tz,co.tz) AS tz
      FROM hr_employee_version v JOIN res_company co ON co.id=v.company_id
      JOIN hr_employee e ON e.id=v.employee_id
      LEFT JOIN hr_work_schedule ws ON ws.id=coalesce(v.work_schedule_id,e.work_schedule_id)
     WHERE v.company_id=$1 AND v.id=ANY($2::bigint[])
), days AS (
    SELECT p.id, p.employee_id, d.day::date AS day,
           (d.day AT TIME ZONE p.tz) AT TIME ZONE 'UTC' AS utc_start,
           ((d.day+interval '1 day') AT TIME ZONE p.tz) AT TIME ZONE 'UTC' AS utc_end
      FROM periods p CROSS JOIN LATERAL
           generate_series(p.first::timestamp,p.last::timestamp,interval '1 day') d(day)
), scheduled AS (
    -- Assigned shifts replace the weekly pattern on the local dates they cover, as for leave.
    SELECT t.id,sum(t.minutes)::numeric/60 AS hours,count(*) AS days
      FROM (SELECT d.id,coalesce(
                (SELECT sum(extract(epoch FROM least(s.end_at,d.utc_end)-greatest(s.start_at,d.utc_start)))/60
                   FROM hr_employee_shift s
                  WHERE s.employee_id=d.employee_id AND s.start_at<d.utc_end AND s.end_at>d.utc_start),
                (SELECT sum(i.end_minute-i.start_minute) FROM hr_leave_interval i
                  WHERE i.schedule_id=p.schedule AND i.weekday=extract(isodow FROM d.day))) AS minutes
              FROM periods p JOIN days d ON d.id=p.id
             WHERE NOT EXISTS (SELECT 1 FROM hr_leave_holiday h WHERE h.company_id=$1 AND h.day=d.day
                                  AND (h.location_id IS NULL OR h.location_id=p.work_location_id))) t
     WHERE t.minutes>0 GROUP BY t.id
), attendance_days AS (
    SELECT d.id,d.day,
           sum(extract(epoch FROM least(a.check_out,d.utc_end)-greatest(a.check_in,d.utc_start))) AS seconds
      FROM days d JOIN hr_attendance a ON a.company_id=$1 AND a.employee_id=d.employee_id AND a.voided IS NOT TRUE
       AND a.check_in<d.utc_end AND a.check_out>d.utc_start
     GROUP BY d.id,d.day
), attendance AS (
    SELECT id,sum(seconds)/3600 AS hours,count(*) AS days FROM attendance_days GROUP BY id
), forgotten AS (
    -- A month can be paid before it ends, while people are at work: a running shift adds its hours
    -- once it is closed. When the days of the batch are over, or when the shift is open for longer
    -- than anybody works, its hours would be missing for good.
    SELECT p.id,((a.check_in AT TIME ZONE 'UTC') AT TIME ZONE p.tz)::date::text AS since
      FROM periods p JOIN hr_attendance a ON a.company_id=$1 AND a.employee_id=p.employee_id AND a.check_out IS NULL
       AND a.check_in<((p.last+1)::timestamp AT TIME ZONE p.tz) AT TIME ZONE 'UTC'
       AND (p.last<(now() AT TIME ZONE p.tz)::date OR a.check_in<(now() AT TIME ZONE 'UTC')-interval '16 hours')
), leave_hours AS (
    -- A day that became a holiday after the approval is not in the scheduled hours either.
    SELECT p.id,sum(extract(epoch FROM (s.end_at-s.start_at)))/3600 AS hours,
           sum(extract(epoch FROM (s.end_at-s.start_at))) FILTER (WHERE t.unpaid AND NOT EXISTS (
               SELECT 1 FROM hr_leave_holiday h WHERE h.company_id=$1 AND h.day=s.day
                  AND (h.location_id IS NULL OR h.location_id=p.work_location_id)))/3600 AS unpaid
      FROM periods p JOIN hr_leave_request r ON r.company_id=$1 AND r.employee_id=p.employee_id AND r.state='approved'
      JOIN hr_leave_type t ON t.id=r.type_id
      JOIN hr_leave_slot s ON s.request_id=r.id AND s.day BETWEEN p.first AND p.last GROUP BY p.id
)
SELECT p.id,coalesce(a.hours,0)::numeric,coalesce(a.days,0)::bigint,coalesce(l.hours,0)::numeric,f.since,coalesce(s.hours,0)::numeric,coalesce(s.days,0)::bigint,coalesce(l.unpaid,0)::numeric
  FROM periods p LEFT JOIN attendance a ON a.id=p.id LEFT JOIN leave_hours l ON l.id=p.id LEFT JOIN scheduled s ON s.id=p.id LEFT JOIN forgotten f ON f.id=p.id
