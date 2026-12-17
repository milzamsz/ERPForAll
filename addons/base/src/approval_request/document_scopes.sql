-- A business receipt has the same inbox and signatures as a technical request. Its
-- audience follows the document company, the current stage, and actual prior signers.
business_current AS (
    SELECT id, requester_id, document_owner_id, document_submitter_id, state, document_company_id AS company, current_step,
           document_stages->(current_step-1) AS stage
    FROM ir_approval_request WHERE document_id IS NOT NULL
), business_groups(id,gid) AS (
    SELECT id,(stage->>'group')::bigint FROM business_current WHERE state='pending' AND stage->>'group' IS NOT NULL
    UNION SELECT id,jsonb_array_elements_text(stage->'group_ids')::bigint FROM business_current WHERE state='pending'
    UNION SELECT g.id,i.gid FROM business_groups g JOIN res_groups_implied_rel i ON i.hid=g.gid
), business_grants AS (
    SELECT id,company,document_owner_id AS uid,true AS mine,false AS pending,false AS signed FROM business_current
    UNION ALL SELECT id,company,document_submitter_id,true,false,false FROM business_current
       WHERE document_submitter_id IS DISTINCT FROM requester_id
    UNION ALL SELECT c.id,c.company,d.reviewer_id,false,false,true FROM business_current c
       JOIN ir_approval_decision d ON d.request_id=c.id
    UNION ALL SELECT c.id,c.company,u.id,false,true,false FROM business_current c
       JOIN res_users u ON u.active AND NOT u.share AND u.id<>{superuser} AND u.id IS DISTINCT FROM c.requester_id AND u.id IS DISTINCT FROM c.document_owner_id AND u.id IS DISTINCT FROM c.document_submitter_id
         AND (u.id=(c.stage->>'user')::bigint OR (c.stage->'user_ids') @> to_jsonb(u.id) OR EXISTS(
           SELECT FROM business_groups g JOIN res_groups_users_rel rel ON rel.gid=g.gid
             WHERE g.id=c.id AND rel.uid=u.id))
       WHERE c.state='pending' AND EXISTS(SELECT FROM res_company WHERE id=c.company AND active)
         AND NOT EXISTS(SELECT FROM ir_approval_decision d WHERE d.request_id=c.id AND d.reviewer_id=u.id)
), business_scopes AS (
    SELECT g.id AS request_id,g.uid AS viewer_id,bool_or(mine) AS is_mine,bool_or(pending) AS to_review,
         bool_or(signed) AS is_reviewed,company AS document_company_id
    FROM business_grants g JOIN res_company_users_rel m ON m.user_id=g.uid AND m.cid=g.company
    GROUP BY g.id,g.uid,g.company
)
