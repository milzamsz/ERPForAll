// SPDX-License-Identifier: MIT OR Apache-2.0
//! Period grids over dated numeric records. Dimensions are authorized model fields.
use erp_sdk::FieldType;
use erp_sdk::prelude::*;
use erp_sdk::views::{
    CheckedViewInput, DescriptionBudget, DescriptionValue, DescriptionValueBuilder,
    MetadataFieldSet, ViewError, ViewResult, ViewTypeContribution, ViewTypeDecl, grid_schema,
};

erp_sdk::addon!(
    name = "web_grid",
    exact_only = true,
    depends = ["base", "web"]
);
erp_sdk::model_ref!(pub View = "ir.ui.view");
erp_sdk::model_ref!(pub ActionView = "ir.actions.act_window.view");

#[extend(View, addon = "web_grid")]
pub struct GridViewType {
    #[field(selection, selection_add = [("grid", "Grid")], ondelete = [("grid", "cascade")])]
    pub r#type: Option<Arc<str>>,
}

#[extend(ActionView, addon = "web_grid")]
pub struct GridActionType {
    #[field(selection, selection_add = [("grid", "Grid")], ondelete = [("grid", "cascade")])]
    pub view_mode: Option<Arc<str>>,
}

struct Grid<'a> {
    row: &'a str,
    scope: Option<&'a str>,
    unit: Option<&'a str>,
    available: Option<&'a str>,
    lines: Vec<&'a str>,
    interval: Option<&'a str>,
    period: &'a str,
    measure: &'a str,
    edit: bool,
}

fn invalid(reason: impl Into<String>) -> ViewError {
    ViewError::InvalidDescription(reason.into())
}

fn grid<'a>(input: &'a CheckedViewInput<'_>) -> ViewResult<Grid<'a>> {
    let root = input.root().ok_or_else(|| invalid("Missing grid root."))?;
    if root.tag() != "grid" || root.children().next().is_some() || !root.text().trim().is_empty() {
        return Err(invalid("A grid requires a single empty <grid> element."));
    }
    for (key, _) in root.attributes() {
        if !matches!(
            key,
            "string"
                | "row"
                | "scope"
                | "period"
                | "measure"
                | "edit"
                | "unit"
                | "lines"
                | "interval"
                | "available"
        ) {
            return Err(invalid(format!("Unsupported grid attribute '{key}'.")));
        }
    }
    let required = |key| {
        root.attr(key)
            .ok_or_else(|| invalid(format!("Grid requires '{key}'.")))
    };
    let row = required("row")?;
    let scope = root.attr("scope");
    let period = required("period")?;
    let measure = required("measure")?;
    let ty = |name| {
        input
            .field_spec(name)
            .filter(|f| f.has_column())
            .map(|f| &f.ty)
    };
    for field in [Some(row), scope].into_iter().flatten() {
        if !matches!(
            ty(field),
            Some(FieldType::Many2one { .. } | FieldType::Char { .. } | FieldType::Selection { .. })
        ) {
            return Err(invalid(format!(
                "Grid dimension '{field}' requires a stored relation, char or selection."
            )));
        }
    }
    let unit = root.attr("unit");
    let numeric = match ty(measure) {
        Some(FieldType::Integer | FieldType::Float { .. }) => true,
        Some(FieldType::Monetary {
            currency_field: Some(currency),
        }) => {
            if unit != Some(currency.as_str()) || !matches!(root.attr("edit"), Some("0" | "false"))
            {
                return Err(invalid(
                    "A monetary grid requires its currency as the unit and edit disabled.",
                ));
            }
            true
        }
        _ => false,
    };
    if scope == Some(row) || !matches!(ty(period), Some(FieldType::Date)) || !numeric {
        return Err(invalid(
            "Grid requires distinct row dimensions, a stored date, and a stored numeric measure.",
        ));
    }
    if let Some(name) = unit
        && !matches!(
            input.field_spec(name).map(|field| &field.ty),
            Some(FieldType::Many2one { .. } | FieldType::Char { .. } | FieldType::Selection { .. })
        )
    {
        return Err(invalid("Grid unit requires a relation, char or selection."));
    }
    let lines = match root.attr("lines") {
        Some(names) => metric_lines(names, measure, |name| {
            matches!(
                input.field_spec(name).map(|field| &field.ty),
                Some(FieldType::Integer | FieldType::Float { .. })
            )
        })?,
        None => Vec::new(),
    };
    let available = root.attr("available");
    if let Some(name) = available
        && (lines.is_empty()
            || !matches!(
                input.field_spec(name).map(|field| &field.ty),
                Some(FieldType::Boolean)
            ))
    {
        return Err(invalid(
            "Grid availability requires metric lines and a Boolean field.",
        ));
    }
    let interval = root.attr("interval");
    if interval.is_some_and(|value| value != "week") {
        return Err(invalid("The supported grid interval is 'week'."));
    }
    let edit = match root.attr("edit") {
        None | Some("1" | "true") => true,
        Some("0" | "false") => false,
        _ => return Err(invalid("Grid edit must be a boolean.")),
    };
    Ok(Grid {
        row,
        scope,
        unit,
        available,
        lines,
        interval,
        period,
        measure,
        edit,
    })
}

fn metric_lines<'a>(
    names: &'a str,
    measure: &str,
    numeric: impl Fn(&str) -> bool,
) -> ViewResult<Vec<&'a str>> {
    let mut lines = Vec::new();
    for name in names.split(',').map(str::trim) {
        if lines.len() == 12 || lines.contains(&name) || !numeric(name) {
            return Err(invalid(
                "Grid lines require at most twelve distinct numeric fields.",
            ));
        }
        lines.push(name);
    }
    if !lines.contains(&measure) {
        return Err(invalid("Grid lines must include the editable measure."));
    }
    Ok(lines)
}

fn validate(input: &CheckedViewInput<'_>, budget: &DescriptionBudget) -> ViewResult<()> {
    budget.check()?;
    grid(input).map(drop)
}

fn build(
    input: &CheckedViewInput<'_>,
    output: DescriptionValueBuilder<'_>,
) -> ViewResult<DescriptionValue> {
    let grid = grid(input)?;
    grid.write(input.root_model(), output)
}

impl Grid<'_> {
    fn write(
        &self,
        model: &str,
        output: DescriptionValueBuilder<'_>,
    ) -> ViewResult<DescriptionValue> {
        output.object(|root| {
            root.set("root", |v| v.integer(0))?;
            root.set("nodes", |nodes| {
                nodes.array(1, |_, n| {
                    n.variant("grid", |v| {
                        v.object(|node| {
                            for (key, field) in [
                                ("row", Some(self.row)),
                                ("scope", self.scope),
                                ("unit", self.unit),
                                ("available", self.available),
                                ("period", Some(self.period)),
                                ("measure", Some(self.measure)),
                            ] {
                                if let Some(field) = field {
                                    node.set(key, |v| v.field_handle(model, field))?;
                                }
                            }
                            if !self.lines.is_empty() {
                                node.set("lines", |v| {
                                    v.array(self.lines.len(), |index, field| {
                                        field.field_handle(model, self.lines[index])
                                    })
                                })?;
                            }
                            if let Some(interval) = self.interval {
                                node.set("interval", |v| v.text(interval))?;
                            }
                            node.set("edit", |v| v.boolean(self.edit))
                        })
                    })
                })
            })
        })
    }
}

fn declaration() -> ViewResult<ViewTypeDecl> {
    ViewTypeDecl::builder("web_grid", "grid")
        .wire_major(1)
        .renderer("web.grid")
        .schema(&grid_schema()?)
        .validator(validate)
        .builder(build)
        .metadata_fields(MetadataFieldSet::builder().arch_references().finish()?)
        .methods(&[])
        .finish()
}

/// Published when the grid addon is installed.
pub fn view_type_contributions() -> [ViewTypeContribution; 1] {
    [ViewTypeContribution::new(&ADDON, &[declaration])]
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::views::{
        DescriptionBuilder,
        wire::{ViewIdentity, ViewNode, ViewType},
    };

    #[test]
    fn metric_lines_are_unique_numeric_and_include_the_measure() {
        let numeric = |name: &str| matches!(name, "forecast" | "stock");
        assert_eq!(
            metric_lines("stock, forecast", "forecast", numeric).unwrap(),
            ["stock", "forecast"]
        );
        for fields in [
            "stock",
            "forecast,company",
            "forecast,forecast",
            "forecast,",
            "",
        ] {
            assert!(metric_lines(fields, "forecast", numeric).is_err());
        }
    }

    #[test]
    fn a_budget_grid_is_described_with_its_own_fields_and_write_policy()
    -> Result<(), Box<dyn std::error::Error>> {
        let decl = declaration()?;
        let budget = DescriptionBudget::new();
        let grid = Grid {
            row: "account_id",
            scope: Some("company_id"),
            unit: Some("currency_id"),
            available: Some("is_current"),
            lines: vec!["target", "balance"],
            interval: Some("week"),
            period: "week",
            measure: "target",
            edit: false,
        };
        let payload = DescriptionBuilder::new(decl.schema(), &budget)
            .build(|output| grid.write("budget.target", output))?;
        let view = payload
            .builtin_view(
                ViewIdentity::Generated {},
                ViewType::Grid,
                "web.grid",
                &budget,
            )?
            .into_parts()
            .0;
        let [
            ViewNode::Grid {
                row,
                scope: Some(scope),
                unit: Some(unit),
                available: Some(available),
                lines: Some(lines),
                interval: Some(interval),
                period,
                measure,
                edit: false,
            },
        ] = view.nodes.as_slice()
        else {
            panic!("Expected a scoped, read-only grid")
        };
        assert_eq!(row.model, "budget.target");
        assert_eq!(row.name, "account_id");
        assert_eq!(scope.name, "company_id");
        assert_eq!(unit.name, "currency_id");
        assert_eq!(available.name, "is_current");
        assert_eq!(interval, "week");
        assert_eq!(
            lines
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["target", "balance"]
        );
        assert_eq!(period.name, "week");
        assert_eq!(measure.name, "target");
        Ok(())
    }
}
