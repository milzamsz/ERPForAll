-- Only publish approved availability intervals; private medical details are never joined.
SELECT jsonb_build_object(
         'name','Unavailable','kind','leave','company_id',r.company_id,
         'employee_id',r.employee_id,'user_id',e.user_id,
         'start',to_char(s.start_at,'YYYY-MM-DD"T"HH24:MI:SS"Z"'),
         'end',to_char(s.end_at,'YYYY-MM-DD"T"HH24:MI:SS"Z"'),'all_day',false
       )
  FROM hr_leave_slot s
  JOIN hr_leave_request r ON r.id=s.request_id
  JOIN hr_employee e ON e.id=r.employee_id
 WHERE r.company_id=$1 AND r.state='approved' AND s.day BETWEEN $2 AND $3
UNION ALL
SELECT jsonb_build_object(
         'name',h.name,'kind','holiday','company_id',h.company_id,
         'location_id',h.location_id,'user_id',NULL,'employee_id',NULL,
         'affected_user_ids',CASE WHEN h.location_id IS NOT NULL THEN
             COALESCE((SELECT jsonb_agg(e.user_id ORDER BY e.user_id) FROM hr_employee e
                        WHERE e.company_id=h.company_id AND e.active AND e.user_id IS NOT NULL
                          AND e.work_location_id=h.location_id),'[]'::jsonb)
             ELSE NULL END,
         'start',to_char(h.day::timestamp AT TIME ZONE c.tz AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"'),
         'end',to_char((h.day+1)::timestamp AT TIME ZONE c.tz AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"'),
         'all_day',true,'zone',c.tz
       )
  FROM hr_leave_holiday h JOIN res_company c ON c.id=h.company_id
 WHERE h.company_id=$1 AND h.day BETWEEN $2 AND $3
 LIMIT 10001
