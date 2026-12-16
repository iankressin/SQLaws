use std::collections::BTreeMap;

use sqlws_ir::{
    Catalog, Claim, ClaimResult, RelationalExpression, SchemaName, TableInstance, TableName,
    VerificationBound, VerificationSpec,
};
use sqlws_laws::{
    Call, Form, Host, LawError, Relation, Site, TableRef, World, WorldError, axiom_subject, bind,
    holds,
};
use sqlws_solver::{InputDomain, verify_in_domain};

use crate::support::host::CatalogHost;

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
        let mut laws = Vec::new();
        let mut law_calls = Vec::new();
        for call in &self.laws {
            for claim in bind(call, &law_site)? {
                laws.push(claim);
                law_calls.push(call.clone());
            }
        }
        let mut axioms = Vec::new();
        for call in &self.axioms {
            axioms.extend(bind_axiom(host, call)?);
        }
        let spec = VerificationSpec {
            catalog: self.catalog.clone(),
            axioms,
            laws,
            max_bound: self.max_bound,
        };
        Ok(BoundSpec { spec, law_calls })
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

pub(crate) fn verified(plan: &RelationalExpression, spec: &CallSpec) -> Vec<(Call, ClaimResult)> {
    verified_in_domain(plan, spec, InputDomain::POSTGRES)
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

#[test]
fn bind_pairs_each_claim_with_its_call() {
    use crate::support::dsl::{not_null_law, scan, spec, tables, unique_axiom, unique_law};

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
