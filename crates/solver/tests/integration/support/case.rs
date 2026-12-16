use crate::support::prelude::*;

#[derive(Debug, Clone)]
pub(crate) struct CallSpec {
    pub(crate) catalog: Catalog,
    pub(crate) axioms: Vec<Call>,
    pub(crate) laws: Vec<Call>,
    pub(crate) max_bound: VerificationBound,
}

#[derive(Debug, Clone)]
pub(crate) struct BoundSpec {
    pub(crate) spec: VerificationSpec,
    pub(crate) law_calls: Vec<Call>,
}

impl CallSpec {
    pub(crate) fn bind(&self, plan: &RelationalExpression) -> Result<BoundSpec, LawError> {
        let host = CatalogHost { catalog: &self.catalog };
        let query = Relation::from_plan(&self.catalog, plan.clone())?;
        let law_site = Site { subject: &query, host: &host, form: Form::Law };
        let mut bound_laws = Vec::new();
        for call in &self.laws {
            bound_laws
                .extend(bind(call, &law_site)?.into_iter().map(|claim| (call.clone(), claim)));
        }
        let (law_calls, laws) = bound_laws.into_iter().unzip();
        let axioms: Vec<Vec<Claim>> =
            self.axioms.iter().map(|call| bind_axiom(host, call)).collect::<Result<_, _>>()?;
        let (catalog, max_bound) = (self.catalog.clone(), self.max_bound);
        let spec = VerificationSpec { catalog, axioms: axioms.concat(), laws, max_bound };
        Ok(BoundSpec { spec, law_calls })
    }

    /// The bound spec and its one law claim, which `plan` must bind.
    pub(crate) fn bind_one(&self, plan: &RelationalExpression) -> (VerificationSpec, Claim) {
        let bound =
            self.bind(plan).unwrap_or_else(|err| panic!("{:?} must bind: {err:?}", self.laws));
        let [claim] = <[Claim; 1]>::try_from(bound.spec.laws.clone())
            .unwrap_or_else(|claims| panic!("expected one claim for {:?}: {claims:#?}", self.laws));
        (bound.spec, claim)
    }

    pub(crate) fn law_holds(
        &self,
        plan: &RelationalExpression,
        law: &Call,
        inputs: &BTreeMap<TableName, TableInstance>,
        output: &TableInstance,
    ) -> Result<bool, LawError> {
        let host = CatalogHost { catalog: &self.catalog };
        let query = Relation::from_plan(&self.catalog, plan.clone())?;
        let site = Site { subject: &query, host: &host, form: Form::Law };
        holds(law, &site, &World::new(output, inputs))
    }

    pub(crate) fn axiom_holds(
        &self,
        axiom: &Call,
        inputs: &BTreeMap<TableName, TableInstance>,
    ) -> Result<bool, LawError> {
        let host = CatalogHost { catalog: &self.catalog };
        let table = subject_table(axiom)?;
        let subject = host.relation(&TableRef::of(&table))?;
        let rows = inputs.get(&table).ok_or(WorldError::MissingTable(table))?;
        let site = Site { subject: &subject, host: &host, form: Form::Axiom };
        holds(axiom, &site, &World::new(rows, inputs))
    }
}

pub(crate) fn subject_table(axiom: &Call) -> Result<TableName, LawError> {
    let subject = axiom_subject(axiom)?;
    let schema = subject.schema.unwrap_or_else(SchemaName::public);
    Ok(TableName::new(schema, subject.name))
}

fn bind_axiom(host: CatalogHost<'_>, call: &Call) -> Result<Vec<Claim>, LawError> {
    let subject = host.relation(&axiom_subject(call)?)?;
    bind(call, &Site { subject: &subject, host: &host, form: Form::Axiom })
}

pub(crate) fn verified_in_domain(
    plan: &RelationalExpression,
    spec: &CallSpec,
    domain: InputDomain,
) -> Vec<(Call, ClaimResult)> {
    let bound = spec.bind(plan).unwrap_or_else(|err| {
        panic!("the spec must bind: {err:?}\nplan: {plan:#?}\nlaws: {:#?}", spec.laws)
    });
    let results = verify_in_domain(plan, &bound.spec, domain).unwrap_or_else(|err| {
        panic!("verification must succeed: {err:?}\nplan: {plan:#?}\nlaws: {:#?}", spec.laws)
    });
    assert_eq!(results.len(), bound.law_calls.len(), "one result per law claim");
    bound.law_calls.into_iter().zip(results).collect()
}

/// Whether `call` sets the law parameter `param`.
pub(crate) fn sets(call: &Call, param: &Param) -> bool {
    match param {
        Param::Flag(field) => call.get(field) == Some(&Value::Flag(true)),
        Param::Column(field) => call.get(field).is_some(),
        Param::Columns(field) => {
            matches!(call.get(field), Some(Value::Columns(columns)) if !columns.is_empty())
        }
        Param::KeyMap(field) => {
            matches!(call.get(field), Some(Value::Pairs(pairs)) if !pairs.is_empty())
        }
        Param::Table { table, .. } => call.get(table).is_some(),
        Param::TableColumn { table, column, .. } => {
            call.get(table).is_some() && call.get(column).is_some()
        }
        Param::Arrow(left, right) | Param::OptionalArrow(left, right) => {
            sets(call, left) && sets(call, right)
        }
    }
}

/// The field an option `param` sets, or `None` for a parameter that is not an option.
pub(crate) const fn option_field(param: &Param) -> Option<&'static str> {
    match *param {
        Param::Column(field)
        | Param::Columns(field)
        | Param::Flag(field)
        | Param::KeyMap(field) => Some(field),
        Param::Table { .. }
        | Param::TableColumn { .. }
        | Param::Arrow(..)
        | Param::OptionalArrow(..) => None,
    }
}

#[test]
fn bind_pairs_each_claim_with_its_call() {
    let catalog = tables(&[("t", "a int")]);
    let laws = vec![unique_law(&["a"], true), not_null_law("a")];
    let axioms = vec![unique_axiom("t", &["a"], false)];
    let spec = spec(catalog, axioms, laws.clone(), 2);
    let bound = spec.bind(&scan("t", None)).expect("the spec must bind");
    assert_eq!(bound.law_calls, laws);
    let labels: Vec<&str> = bound.spec.laws.iter().map(|claim| claim.label.text.as_str()).collect();
    assert_eq!(labels, ["unique(a, nulls_distinct = true)", "not_null(a)"]);
    assert_eq!(bound.spec.axioms.len(), 1);
}
