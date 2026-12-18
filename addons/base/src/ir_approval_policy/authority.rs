// SPDX-License-Identifier: MIT OR Apache-2.0
//! Requester authority is a property of a revision. Covering a stage is not a signature.
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as Json;
use std::collections::{BTreeMap, BTreeSet};

/// Determine which applicable stages a direct requester covers. Keys and grants use
/// one-based positions in the published plan, *before* condition filtering. Grants are
/// explicit, non-transitive and only effective from a stage that also applies.
///
/// # Errors
/// Refuses malformed eligibility vectors, modes and invalid or repeated grants.
pub fn skipped_steps(
    mode: &str,
    steps: &[Json],
    qualifies: &[bool],
    applies: &[bool],
) -> Result<BTreeMap<i32, String>> {
    if !matches!(mode, "independent" | "own" | "through")
        || steps.len() != applies.len()
        || steps.len() != qualifies.len()
        || steps.len() > 16
    {
        return Err(Error::validation(
            "Invalid requester authority configuration.",
        ));
    }
    let mut skipped = BTreeMap::new();
    for (index, step) in steps.iter().enumerate() {
        let position =
            i32::try_from(index + 1).map_err(|_| Error::validation("Invalid stage number."))?;
        let grants = covered_positions(mode, step, position)?;
        if mode == "independent" || !applies[index] || !qualifies[index] {
            continue;
        }
        let name = step["name"]
            .as_str()
            .ok_or_else(|| Error::validation("Name each approval stage."))?;
        let basis = format!("Requester qualifies at stage {position} ({name})");
        skipped.insert(position, basis.clone());
        for earlier in grants {
            let ix = usize::try_from(earlier - 1)
                .map_err(|_| Error::validation("Invalid stage number."))?;
            if applies[ix] {
                skipped
                    .entry(earlier)
                    .or_insert_with(|| format!("{basis} with explicit coverage"));
            }
        }
    }
    Ok(skipped)
}

fn covered_positions(mode: &str, step: &Json, position: i32) -> Result<BTreeSet<i32>> {
    let mut grants = BTreeSet::new();
    let Some(raw) = step.get("covers") else {
        return Ok(grants);
    };
    let earlier = raw
        .as_array()
        .ok_or_else(|| Error::validation("Covered stages must be an array of stage numbers."))?;
    for item in earlier {
        let number = item.as_i64().and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n > 0 && *n < position && mode == "through")
            .ok_or_else(|| Error::validation("Only 'Skip through authorized level' may cover explicitly selected earlier stages."))?;
        if !grants.insert(number) {
            return Err(Error::validation(
                "A covered stage may be listed only once.",
            ));
        }
    }
    Ok(grants)
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::serde_json::json;

    #[test]
    fn approval_authority_matrix_preserves_independent_and_uncovered_reviews() -> Result<()> {
        let steps = [
            json!({"name":"Purchasing"}),
            json!({"name":"Finance","covers":[1]}),
            json!({"name":"Director","covers":[1,2]}),
        ];
        let ordinary = [
            json!({"name":"Purchasing"}),
            json!({"name":"Finance"}),
            json!({"name":"Director"}),
        ];
        for (roles, own, through) in [
            ([false, false, false], vec![], vec![]),
            ([true, false, false], vec![1], vec![1]),
            ([false, true, false], vec![2], vec![1, 2]),
            ([false, false, true], vec![3], vec![1, 2, 3]),
            ([true, false, true], vec![1, 3], vec![1, 2, 3]),
        ] {
            assert!(skipped_steps("independent", &ordinary, &roles, &[true; 3])?.is_empty());
            assert_eq!(
                skipped_steps("own", &ordinary, &roles, &[true; 3])?
                    .into_keys()
                    .collect::<Vec<_>>(),
                own
            );
            assert_eq!(
                skipped_steps("through", &ordinary, &roles, &[true; 3])?
                    .into_keys()
                    .collect::<Vec<_>>(),
                own
            );
            assert_eq!(
                skipped_steps("through", &steps, &roles, &[true; 3])?
                    .into_keys()
                    .collect::<Vec<_>>(),
                through
            );
        }
        assert!(
            skipped_steps(
                "through",
                &steps,
                &[false, true, false],
                &[true, false, true]
            )?
            .is_empty()
        );
        assert_eq!(
            skipped_steps(
                "through",
                &steps,
                &[false, false, true],
                &[false, true, true]
            )?
            .into_keys()
            .collect::<Vec<_>>(),
            vec![2, 3]
        );
        Ok(())
    }

    #[test]
    fn approval_authority_rejects_implicit_or_invalid_grants() {
        for grant in [
            json!([0]),
            json!([2]),
            json!([3]),
            json!(1),
            json!(["1"]),
            json!([1, 1]),
        ] {
            let steps = [
                json!({"name":"Purchasing"}),
                json!({"name":"Finance","covers":grant}),
            ];
            assert!(skipped_steps("through", &steps, &[false, true], &[true; 2]).is_err());
        }
        let steps = [
            json!({"name":"Purchasing"}),
            json!({"name":"Finance","covers":[1]}),
        ];
        for mode in ["own", "independent", "unknown"] {
            assert!(skipped_steps(mode, &steps, &[false, true], &[true; 2]).is_err());
        }
    }
}
