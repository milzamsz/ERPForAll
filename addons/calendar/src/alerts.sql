-- Only the viewer's invitations and reminders. A pending response stays visible
-- even while the viewer browses another week or another ERP app. The occurrences of a
-- series share one entry, so a long series does not hide other invitations. A cancelled
-- meeting is announced for three days or until it would have started.
WITH mine AS (
    SELECT e.id, e.name, e.start_at, e.reminder_minutes, e.cancelled, e.write_date,
           e.company_id, e.owner_id, e.series_key, e.occurrence, i.response
      FROM calendar_event e
      LEFT JOIN calendar_invitation i ON i.event_id=e.id AND i.user_id=$2
     WHERE e.company_id=ANY($1::bigint[]) AND e.end_at>$3
       AND (e.owner_id=$2 OR i.response IN ('pending','accepted','tentative'))
), due AS (
    SELECT id,name,start_at FROM mine WHERE NOT cancelled AND reminder_minutes>0
       AND start_at <= $3 + reminder_minutes * interval '1 minute'
    ORDER BY start_at,id LIMIT 51
), series AS (
    SELECT DISTINCT ON (cancelled,company_id,owner_id,series_key) cancelled,id,name,start_at,
           count(*) OVER (PARTITION BY cancelled,company_id,owner_id,series_key) AS meetings
      FROM mine
     WHERE (NOT cancelled AND response='pending')
        OR (cancelled AND response IS NOT NULL AND start_at>$3 AND write_date>$3 - interval '3 days')
     ORDER BY cancelled,company_id,owner_id,series_key,occurrence
), invitations AS (
    SELECT * FROM series WHERE NOT cancelled ORDER BY start_at,id LIMIT 51
), cancellations AS (
    SELECT * FROM series WHERE cancelled ORDER BY start_at,id LIMIT 51
)
SELECT kind,jsonb_build_object('id',id,'name',name,'start',to_char(start_at,'YYYY-MM-DD HH24:MI:SS'),'meetings',meetings)
  FROM (
    SELECT 'reminder'::text AS kind,id,name,start_at,1::bigint AS meetings FROM due
    UNION ALL SELECT 'invitation',id,name,start_at,meetings FROM invitations
    UNION ALL SELECT 'cancellation',id,name,start_at,meetings FROM cancellations
  ) alerts
 ORDER BY kind,start_at,id
