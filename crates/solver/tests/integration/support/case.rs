use std::num::NonZeroUsize;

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
        self.judge(plan, law, &World::new(output, inputs))
    }

    pub(crate) fn law_holds_on(
        &self,
        plan: &RelationalExpression,
        law: &Call,
        cx: &Counterexample,
    ) -> Result<bool, LawError> {
        let world = World::new(&cx.output, &cx.inputs).with_parameters(&cx.parameters);
        self.judge(plan, law, &world)
    }

    fn judge(
        &self,
        plan: &RelationalExpression,
        law: &Call,
        world: &World<'_>,
    ) -> Result<bool, LawError> {
        let host = CatalogHost { catalog: &self.catalog };
        let query = Relation::from_plan(&self.catalog, plan.clone())?;
        let site = Site { subject: &query, host: &host, form: Form::Law };
        holds(law, &site, world)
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

pub(crate) fn sets(call: &Call, param: &Param) -> bool {
    match param {
        Param::Flag(field) => call.get(field) == Some(&Value::Flag(true)),
        Param::Column(field)
        | Param::Keyword { field, .. }
        | Param::Output(field)
        | Param::Reference(field) => call.get(field).is_some(),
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
        Param::Inputs { first, .. } => sets(call, first),
        Param::Arrow(left, right) | Param::OptionalArrow(left, right) => {
            sets(call, left) && sets(call, right)
        }
    }
}

pub(crate) const fn option_field(param: &Param) -> Option<&'static str> {
    match *param {
        Param::Column(field)
        | Param::Keyword { field, .. }
        | Param::Reference(field)
        | Param::Output(field)
        | Param::Columns(field)
        | Param::Flag(field)
        | Param::KeyMap(field) => Some(field),
        Param::Table { .. }
        | Param::TableColumn { .. }
        | Param::Inputs { .. }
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

fn store_is_the_first_parameter() -> ScalarExpression {
    let parameter = Parameter { position: NonZeroUsize::MIN, ty: SqlType::Int, nullable: true };
    eq(ucol("store"), ScalarExpression::Parameter(parameter))
}

#[test]
fn a_counterexample_replays_only_with_its_parameter_values() {
    let check = verifier(tables(&[("sales", "store int, paid int, due int")]), 1);
    let plan = project_columns(scan_where("sales", store_is_the_first_parameter()), &["due"]);
    let law = preserves_sum_law("sales", "paid", "due").with("filtered", Value::Flag(true));
    let cx = check.find_violation(&plan, &law).expect("the two columns can differ");
    let spec = check.spec(&law);
    let missing = LawError::from(WorldError::MissingParameter(NonZeroUsize::MIN));
    assert_eq!(spec.law_holds_on(&plan, &law, &cx), Ok(false), "{cx:?}");
    assert_eq!(spec.law_holds(&plan, &law, &cx.inputs, &cx.output), Err(missing));
}

#[test]
fn both_evaluations_of_a_limit_read_the_same_parameter() {
    let catalog =
        tables(&[("sales", "store int, score int, value int"), ("prior", "original int")]);
    let order = OrderKey {
        expr: ucol("score"),
        direction: SortDirection::Desc,
        nulls: NullPlacement::Last,
    };
    let limit = OrderedLimit { id: LimitId(0), partition: Vec::new(), count: 1, keys: vec![order] };
    let input = Box::new(scan_where("sales", store_is_the_first_parameter()));
    let top = RelationalExpression::Limit { input, limit };
    let store = project_columns(top.clone(), &["store"]);
    let value = project_columns(top, &["value"]);
    let check = verifier(catalog, 2);

    let deterministic = Call::new(LawName::new("deterministic"));
    check.proves(&store, &deterministic);
    let cx = check.find_violation(&value, &deterministic).expect("a tie can change the value");
    let assigned = cx.parameters[&NonZeroUsize::MIN].clone();
    assert_eq!(input_cells(&cx, "sales", "store"), [assigned.clone(), assigned]);

    let same_as = Call::new(LawName::new("same_as"))
        .with("reference", Value::Reference("prior.sql".to_owned()));
    let cx = check.find_violation(&store, &same_as).expect("the tables can differ");
    assert_eq!(cx.parameters.len(), 1);
    let (tied, _) = check.spec(&same_as).bind_one(&value);
    assert!(matches!(verify(&value, &tied), Err(SolverError::Inconclusive { .. })));
}
