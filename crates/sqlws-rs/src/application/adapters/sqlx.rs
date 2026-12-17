use ::sqlx::postgres::PgRow;
use ::sqlx::query::{Map, Query as SqlxQuery, QueryAs, QueryScalar};
use ::sqlx::{Execute, IntoArguments, Postgres, QueryBuilder};

use crate::{CheckError, Query, SqlRow, Statement};

#[derive(Clone, Copy, Debug)]
pub struct Sqlx;

impl<'q, R: Send, A: 'q + IntoArguments<'q, Postgres> + Send> Query
    for QueryAs<'q, Postgres, R, A>
{
    type Adapter = Sqlx;
    type Row = R;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self.sql()))
    }
}

impl<'q, R, F, A> Query for Map<'q, Postgres, F, A>
where
    F: FnMut(PgRow) -> Result<R, ::sqlx::Error> + Send,
    A: 'q + IntoArguments<'q, Postgres> + Send,
{
    type Adapter = Sqlx;
    type Row = R;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self.sql()))
    }
}

impl<'q, A: 'q + IntoArguments<'q, Postgres> + Send> Query for SqlxQuery<'q, Postgres, A> {
    type Adapter = Sqlx;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self.sql()))
    }
}

impl<'q, R: Send, A: 'q + IntoArguments<'q, Postgres> + Send> Query
    for QueryScalar<'q, Postgres, R, A>
{
    type Adapter = Sqlx;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self.sql()))
    }
}

impl Query for QueryBuilder<'_, Postgres> {
    type Adapter = Sqlx;
    type Row = SqlRow;

    fn render(self) -> Result<Statement, CheckError> {
        Ok(Statement::new(self.sql()))
    }
}
