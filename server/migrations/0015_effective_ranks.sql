-- Migration 0014 converted legacy ranks into role assignments.
-- Derive directory ranks from the same current permission bits as authorization.
CREATE SQL SECURITY INVOKER VIEW pc_effective_ranks AS
SELECT a.id AS account_id,
       CAST(CASE
           WHEN o.account_id IS NOT NULL THEN 3
           WHEN ((COALESCE(BIT_OR(r.permissions),0) | d.permissions) & 24576) <> 0 THEN 2
           WHEN ((COALESCE(BIT_OR(r.permissions),0) | d.permissions) & 7168) <> 0 THEN 1
           ELSE 0 END AS UNSIGNED) AS effective_rank
FROM pc_accounts a
LEFT JOIN pc_owner o ON o.account_id=a.id
LEFT JOIN pc_account_roles ar ON ar.account_id=a.id
LEFT JOIN pc_roles r ON r.id=ar.role_id
CROSS JOIN pc_roles d
WHERE d.is_default
GROUP BY a.id, o.account_id, d.permissions;
