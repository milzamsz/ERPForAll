//! Model and field reflection tables (`ir.model`, `ir.model.fields`, `ir.model.relation`) and XML IDs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use erp_fields::{Error, FieldType, Result};
use erp_registry::ModelKind;

use crate::{Row, Transaction};

fn cell<'a, T: postgres_types::FromSql<'a>>(row: &'a Row, index: usize) -> Result<T> {
    row.try_get(index).map_err(|e| Error::db(e.to_string()))
}

/// Synchronize registry models and fields into reflection tables `ir_model`, `ir_model_fields`, and `ir_model_relation`
/// with external identifiers in `ir_model_data`.
pub async fn reflect_models(tx: &mut Transaction) -> Result<()> {
    let registry = Arc::clone(tx.env().registry());
    if registry.model("ir.model").is_none() || registry.model("ir.model.fields").is_none() {
        return Ok(());
    }

    // Every module in an upgrade can change the metadata. Take a fresh snapshot for
    // this pass and lock matching rows until commit, including those we leave unchanged.
    // Model and field keys are not unique: as before, reflect just one row per key.
    let names: Vec<_> = registry.models().iter().map(|m| m.name).collect();
    let model_rows = tx
        .query(
            "SELECT id, model, name, state, transient FROM ir_model
             WHERE model = ANY($1) ORDER BY id FOR NO KEY UPDATE",
            &[&names],
        )
        .await?;
    let mut models = HashMap::new();
    for row in &model_rows {
        models.entry(cell::<&str>(row, 1)?).or_insert(row);
    }
    let model_ids = models
        .values()
        .map(|row| cell::<i64>(row, 0))
        .collect::<Result<Vec<_>>>()?;
    let field_rows = tx
        .query(
            "SELECT id, model_id, name,
                    ARRAY[field_description, help, ttype, relation, relation_field, relation_table,
                          column1, column2, index, related]::text[],
                    ARRAY[store, readonly, required, copied, selectable, translate], state
             FROM ir_model_fields WHERE model_id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
            &[&model_ids],
        )
        .await?;
    let mut fields = HashMap::new();
    for row in &field_rows {
        fields
            .entry((cell::<i64>(row, 1)?, cell::<&str>(row, 2)?))
            .or_insert(row);
    }
    let has_selection = registry.model("ir.model.fields.selection").is_some();
    let mut selections = HashMap::new();
    if has_selection {
        let field_ids = fields
            .values()
            .map(|row| cell::<i64>(row, 0))
            .collect::<Result<Vec<_>>>()?;
        for row in tx
            .query(
                "SELECT id, field_id, value, sequence,
                    CASE WHEN jsonb_typeof(name->'en_US') = 'string' THEN name->>'en_US' END
             FROM ir_model_fields_selection WHERE field_id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
                &[&field_ids],
            )
            .await?
        {
            selections.insert(
                (cell::<i64>(&row, 1)?, cell::<String>(&row, 2)?),
                (
                    cell::<i64>(&row, 0)?,
                    cell::<Option<i32>>(&row, 3)?,
                    cell::<Option<String>>(&row, 4)?,
                ),
            );
        }
    }
    let has_relation = registry.model("ir.model.relation").is_some();
    let mut relations = HashSet::new();
    if has_relation {
        for row in tx.query("SELECT name FROM ir_model_relation", &[]).await? {
            relations.insert(cell::<String>(&row, 0)?);
        }
    }
    let has_model_data = registry.model("ir.model.data").is_some();
    let mut xml_ids = Vec::new();

    for model in registry.models() {
        // MRO is newest-first. An addon extension may contribute fields and methods for an
        // existing model, but it does not take ownership of that model's canonical XML ID.
        // Use the original declaration; a new/classically inherited model still has its own
        // declaration under its own name.
        let model_addon = model
            .mro
            .iter()
            .rev()
            .find(|d| d.name == model.name)
            .map(|d| d.addon)
            .ok_or_else(|| {
                Error::programming(format!(
                    "Model '{}' has no declaring model in its MRO",
                    model.name
                ))
            })?;

        // 1. Reflect ir.model
        let transient = model.kind == ModelKind::Transient;
        let model_id: i64 = if let Some(row) = models.get(model.name) {
            let id = cell::<i64>(row, 0)?;
            if cell::<Option<&str>>(row, 2)? != Some(model.description.as_str())
                || cell::<Option<&str>>(row, 3)? != Some("base")
                || cell::<Option<bool>>(row, 4)? != Some(transient)
            {
                tx.execute(
                    "UPDATE ir_model SET name = $1, state = 'base', transient = $2 WHERE id = $3",
                    &[&model.description, &transient, &id],
                )
                .await?;
            }
            id
        } else {
            let ins = tx
                .query(
                    r#"
                    INSERT INTO ir_model (name, model, state, transient)
                    VALUES ($1, $2, 'base', $3)
                    RETURNING id
                    "#,
                    &[&model.description, &model.name, &transient],
                )
                .await?;
            cell(&ins[0], 0)?
        };

        let table = model.name.replace('.', "_");
        if has_model_data {
            xml_ids.push((model_addon, format!("model_{table}"), "ir.model", model_id));
        }

        // 2. Reflect ir.model.fields
        for field in &model.fields {
            let ttype = field.ty.type_name();
            let string_label = &field.string;
            let help = field.help;
            let index_val = if field.index.is_some() {
                Some("btree")
            } else {
                None
            };
            let relation = field.ty.comodel();
            let relation_field = match &field.ty {
                FieldType::One2many { inverse, .. } => Some(inverse.as_str()),
                _ => None,
            };
            let (relation_table, col1, col2) = match &field.ty {
                FieldType::Many2many {
                    relation: Some(rel),
                    ..
                } => (
                    Some(rel.table.as_str()),
                    Some(rel.column1.as_str()),
                    Some(rel.column2.as_str()),
                ),
                _ => (None, None, None),
            };

            let field_id: i64 = if let Some(row) = fields.get(&(model_id, field.name)) {
                let fid = cell::<i64>(row, 0)?;
                // Keep NULL distinct from false and the empty string.
                if cell::<Vec<Option<&str>>>(row, 3)?
                    != [
                        Some(string_label.as_str()),
                        help,
                        Some(ttype),
                        relation,
                        relation_field,
                        relation_table,
                        col1,
                        col2,
                        index_val,
                        field.related,
                    ]
                    || cell::<Vec<Option<bool>>>(row, 4)?
                        != [
                            field.store,
                            field.readonly,
                            field.required,
                            field.copy,
                            true,
                            false,
                        ]
                        .map(Some)
                    || cell::<Option<&str>>(row, 5)? != Some("base")
                {
                    tx.execute(
                        r#"
                    UPDATE ir_model_fields
                    SET field_description = $1, help = $2, ttype = $3, relation = $4,
                        relation_field = $5, relation_table = $6, column1 = $7, column2 = $8,
                        state = 'base', index = $9, store = $10, readonly = $11, required = $12,
                        copied = $13, related = $14, selectable = true, translate = false
                    WHERE id = $15
                    "#,
                        &[
                            &string_label,
                            &help,
                            &ttype,
                            &relation,
                            &relation_field,
                            &relation_table,
                            &col1,
                            &col2,
                            &index_val,
                            &field.store,
                            &field.readonly,
                            &field.required,
                            &field.copy,
                            &field.related,
                            &fid,
                        ],
                    )
                    .await?;
                }
                fid
            } else {
                let ins = tx
                    .query(
                        r#"
                        INSERT INTO ir_model_fields (
                            name, model_id, model, field_description, help, ttype,
                            relation, relation_field, relation_table, column1, column2,
                            state, index, store, readonly, required, copied, related,
                            selectable, translate
                        ) VALUES (
                            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                            'base', $12, $13, $14, $15, $16, $17, $18, false
                        ) RETURNING id
                        "#,
                        &[
                            &field.name,
                            &model_id,
                            &model.name,
                            &string_label,
                            &help,
                            &ttype,
                            &relation,
                            &relation_field,
                            &relation_table,
                            &col1,
                            &col2,
                            &index_val,
                            &field.store,
                            &field.readonly,
                            &field.required,
                            &field.copy,
                            &field.related,
                            &true,
                        ],
                    )
                    .await?;
                cell(&ins[0], 0)?
            };

            if let Some(tbl) = relation_table
                && has_relation
                && relations.insert(tbl.to_owned())
            {
                tx.execute(
                    "INSERT INTO ir_model_relation (name, model_id, module) VALUES ($1, $2, $3)",
                    &[&tbl, &model_id, &model_addon],
                )
                .await?;
            }

            let field_addon = field.modules.first().copied().unwrap_or(model_addon);
            if has_model_data {
                xml_ids.push((
                    field_addon,
                    format!("field_{table}__{}", field.name),
                    "ir.model.fields",
                    field_id,
                ));
            }

            // 3. Reflect ir.model.fields.selection
            if let FieldType::Selection {
                values: Some(values),
                ..
            } = &field.ty
                && has_selection
            {
                // Repeated keys keep the first id but the last label and sequence.
                // Do not rewrite them back and forth on an unchanged upgrade.
                let mut final_values = HashMap::new();
                for (index, (value, label)) in values.iter().enumerate() {
                    final_values.insert(value, (index as i32, label));
                }
                for (val_key, _) in values {
                    let key = (field_id, val_key.clone());
                    let (sequence, val_label) = final_values[val_key];
                    let sel_id = if let Some((sid, seq, label)) = selections.get(&key) {
                        if *seq != Some(sequence) || label.as_deref() != Some(val_label.as_str()) {
                            tx.execute(
                            r#"
                            UPDATE ir_model_fields_selection
                            SET sequence = $1,
                                name = jsonb_set(COALESCE(name, '{}'::jsonb), '{en_US}', to_jsonb($2::text))
                            WHERE id = $3
                            "#,
                            &[&sequence, &val_label, sid],
                        )
                        .await?;
                        }
                        *sid
                    } else {
                        let ins = tx
                            .query(
                                r#"
                                INSERT INTO ir_model_fields_selection (field_id, value, name, sequence)
                                VALUES ($1, $2, jsonb_build_object('en_US', $3::text), $4)
                                RETURNING id
                                "#,
                                &[&field_id, &val_key, &val_label, &sequence],
                            )
                            .await?;
                        cell(&ins[0], 0)?
                    };

                    selections.insert(key, (sel_id, Some(sequence), Some(val_label.clone())));
                    if has_model_data {
                        let xvalue = val_key.replace(['.', ' '], "_").to_ascii_lowercase();
                        let name = format!("selection__{table}__{}__{xvalue}", field.name);
                        xml_ids.push((field_addon, name, "ir.model.fields.selection", sel_id));
                    }
                }
            }
        }
    }

    if !xml_ids.is_empty() {
        reflect_xml_ids(tx, &xml_ids).await?;
    }
    Ok(())
}

// Two selection values may normalize to the same XML ID. Keep the original insert
// order and the last binding, as with successive ON CONFLICT statements. Lock the
// matching keys before comparing and keep ON CONFLICT for a concurrent insert.
async fn reflect_xml_ids(tx: &mut Transaction, ids: &[(&str, String, &str, i64)]) -> Result<()> {
    let modules: Vec<_> = ids.iter().map(|i| i.0).collect();
    let names: Vec<_> = ids.iter().map(|i| i.1.as_str()).collect();
    let models: Vec<_> = ids.iter().map(|i| i.2).collect();
    let res_ids: Vec<_> = ids.iter().map(|i| i.3).collect();
    tx.execute(
        "WITH wanted AS (
            SELECT DISTINCT ON (module, name) module, name, model, res_id,
                   min(ord) OVER (PARTITION BY module, name) AS first_seen
            FROM unnest($1::text[], $2::text[], $3::text[], $4::bigint[])
                 WITH ORDINALITY AS t(module, name, model, res_id, ord)
            ORDER BY module, name, ord DESC
        ), existing AS (
            SELECT d.module, d.name, d.model, d.res_id
            FROM ir_model_data d JOIN wanted USING (module, name)
            ORDER BY d.id FOR NO KEY UPDATE OF d
        )
        INSERT INTO ir_model_data (module, name, model, res_id, noupdate)
        SELECT w.module, w.name, w.model, w.res_id, false
        FROM wanted w LEFT JOIN existing e USING (module, name)
        WHERE (e.model, e.res_id) IS DISTINCT FROM (w.model, w.res_id)
        ORDER BY w.first_seen
        ON CONFLICT (module, name) DO UPDATE SET model = EXCLUDED.model, res_id = EXCLUDED.res_id",
        &[&modules, &names, &models, &res_ids],
    )
    .await?;
    Ok(())
}
