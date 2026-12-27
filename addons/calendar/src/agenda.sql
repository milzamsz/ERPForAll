-- The viewer's own meetings of every selected company, and the team's of the current one.
WITH meetings AS (
    SELECT e.*, owner.name AS organizer, mine.response AS rsvp,
           (e.owner_id=$2 OR mine.id IS NOT NULL) AS participant,
           ($7::boolean AND NOT (owner.active AND EXISTS (SELECT FROM res_company_users_rel member
                WHERE member.user_id=e.owner_id AND member.cid=e.company_id))) AS can_cancel
    FROM calendar_event e JOIN res_users owner ON owner.id=e.owner_id
    LEFT JOIN calendar_invitation mine ON mine.event_id=e.id AND mine.user_id=$2
    WHERE e.company_id=ANY($6::bigint[]) AND e.cancelled IS NOT TRUE AND e.start_at<$4::text::timestamp
      AND e.end_at>$3::text::timestamp
      AND (($5::boolean AND e.company_id=$1) OR e.owner_id=$2 OR mine.id IS NOT NULL)
    ORDER BY e.start_at,e.id LIMIT 1001
)
SELECT jsonb_build_object(
    'id',CASE WHEN participant OR can_cancel THEN id ELSE NULL END,
    'name',CASE WHEN participant OR NOT private THEN name ELSE 'Busy' END,
    'owner',organizer,'owner_id',owner_id,'mine',owner_id=$2,'rsvp',rsvp,'can_cancel',can_cancel,
    'start',to_char(start_at,'YYYY-MM-DD HH24:MI:SS'),'end',to_char(end_at,'YYYY-MM-DD HH24:MI:SS'),
    'zone',tz,'all_day',all_day
) || CASE WHEN participant OR can_cancel THEN jsonb_build_object('revision',revision,'frequency',frequency)
     ELSE '{}'::jsonb END
  || CASE WHEN participant THEN jsonb_build_object(
    'external_invitation',external_invitation,'private',private,'location',location,'description',description,
    'key',series_key,'destination',destination,'reminder',reminder_minutes,
    'guests',guests,'attendees',coalesce((SELECT jsonb_agg(jsonb_build_object('id',u.id,'name',u.name,'response',i.response) ORDER BY u.name)
        FROM calendar_invitation i JOIN res_users u ON u.id=i.user_id WHERE i.event_id=meetings.id),'[]'::jsonb)
) ELSE '{}'::jsonb END
FROM meetings ORDER BY start_at,id
