-- Start each access path from its indexed contact or organization. In particular, a contact
-- invited to one old case need not scan every newer ticket in its company to find that case.
WITH tickets AS NOT MATERIALIZED (
    SELECT id, reference, name, state, partner_id, organization_id, team_id, portal_named_only, active
    FROM helpdesk_ticket
    WHERE company_id=$1::bigint
      AND ($3::bigint=0 OR id<$3)
      AND ($4::bigint=0 OR id=$4)
      AND ($4<>0 OR active)
), visible AS (
    (SELECT t.id,t.reference,t.name,t.state,t.active AS can_reply,t.active AS can_reopen,t.active AS can_rate
     FROM tickets t
     WHERE NOT COALESCE(t.portal_named_only,false) AND t.partner_id=$2::bigint
     ORDER BY t.id DESC LIMIT 51)
    UNION ALL
    (SELECT t.id,t.reference,t.name,t.state,false,false,false
     FROM res_partner p
     JOIN helpdesk_portal_grant g ON g.company_id=$1 AND g.contact_id=p.id AND g.organization_id=p.commercial_partner_id
     JOIN tickets t ON t.organization_id=g.organization_id
     WHERE p.id=$2 AND NOT COALESCE(t.portal_named_only,false) AND t.partner_id IS DISTINCT FROM p.id
     ORDER BY t.id DESC LIMIT 51)
    UNION ALL
    (SELECT t.id,t.reference,t.name,t.state,(t.active AND n.can_reply IS TRUE),(t.active AND n.can_reopen IS TRUE),(t.active AND n.can_rate IS TRUE)
     FROM res_partner p
     JOIN helpdesk_portal_ticket_grant n ON n.contact_id=p.id
     JOIN tickets t ON t.id=n.ticket_id AND t.portal_named_only
     WHERE p.id=$2 AND (p.company_id IS NULL OR p.company_id=$1) AND ($4<>0 OR n.listed)
     ORDER BY t.id DESC LIMIT 51)
    UNION ALL
    -- Where the team accepts employees, they take part in the tickets shared with them. The
    -- outcome stays with the reporter.
    (SELECT t.id,t.reference,t.name,t.state,t.active,false,false
     FROM helpdesk_ticket_shared_rel s JOIN tickets t ON t.id=s.ticket_id
     JOIN helpdesk_team d ON d.id=t.team_id AND d.active AND d.employee_enabled
     WHERE $5::boolean AND s.partner_id=$2
       AND NOT COALESCE(t.portal_named_only,false) AND t.partner_id IS DISTINCT FROM $2
     ORDER BY t.id DESC LIMIT 51)
)
-- A supervisor's ticket may also be shared with them.
SELECT jsonb_build_object('id',id,'reference',reference,'name',name,'state',state,'can_reply',bool_or(can_reply),
                          'can_reopen',bool_or(can_reopen),'can_rate',bool_or(can_rate))
FROM visible GROUP BY id,reference,name,state ORDER BY id DESC LIMIT 51
