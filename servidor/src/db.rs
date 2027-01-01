use std::ops::Deref;

use libsql::{Builder, Connection, Database, Transaction, TransactionBehavior, Value, params_from_iter};
use serde_json::{Map, Value as Json};
use tokio::sync::{Mutex, MutexGuard};

/// Só acrescente no fim: a posição é a versão gravada em cada banco.
const MIGRATIONS: [&str; 12] = [
    include_str!("../migrations/1.sql"),
    include_str!("../migrations/2.sql"),
    include_str!("../migrations/3.sql"),
    include_str!("../migrations/4.sql"),
    include_str!("../migrations/5.sql"),
    include_str!("../migrations/6.sql"),
    include_str!("../migrations/7.sql"),
    include_str!("../migrations/8.sql"),
    include_str!("../migrations/9.sql"),
    include_str!("../migrations/10.sql"),
    include_str!("../migrations/11.sql"),
    include_str!("../migrations/12.sql"),
];

/// Linha do banco, já no formato que a API devolve.
pub type Row = Map<String, Json>;

pub enum Place {
    Memory,
    Turso { url: String, token: String },
}

pub struct Db {
    database: Database,
    /// Banco na memória: uma conexão só. No Turso cada pedido abre a sua, porque uma conexão parada expira.
    local: Option<Connection>,
    // shortcut: um pedido por vez no banco, para nunca misturar transações; rever se a espera aparecer com muita gente.
    turn: Mutex<()>,
}

/// A vez de usar o banco. Não segure enquanto calcula senha ou lê um envio.
pub struct Lease<'a> {
    connection: Connection,
    _turn: MutexGuard<'a, ()>,
}

impl Deref for Lease<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.connection
    }
}

impl Db {
    pub async fn open(place: Place) -> Result<Db, Box<dyn std::error::Error>> {
        let (database, is_local) = match place {
            Place::Memory => (Builder::new_local(":memory:").build().await?, true),
            Place::Turso { url, token } => (Builder::new_remote(url, token).build().await?, false),
        };
        let connection = database.connect()?;
        if is_local {
            connection.execute("PRAGMA foreign_keys = ON", ()).await?;
        }
        // Sem isto, apagar um servidor deixaria mensagens e convites para trás.
        if number(&one(&connection, "PRAGMA foreign_keys", vec![]).await?, "foreign_keys") != 1 {
            return Err("O banco está com as chaves estrangeiras desligadas.".into());
        }
        migrate(&connection).await?;
        Ok(Db { database, local: is_local.then_some(connection), turn: Mutex::new(()) })
    }

    pub async fn lease(&self) -> Result<Lease<'_>, libsql::Error> {
        let turn = self.turn.lock().await;
        let connection = match &self.local {
            Some(connection) => connection.clone(),
            None => self.database.connect()?,
        };
        Ok(Lease { connection, _turn: turn })
    }
}

async fn migrate(connection: &Connection) -> Result<(), Box<dyn std::error::Error>> {
    // O Turso recusa `PRAGMA user_version = N`, então a versão fica em uma tabela comum.
    connection.execute("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL)", ()).await?;
    let version = number(&one(connection, "SELECT MAX(version) AS version FROM schema_version", vec![]).await?, "version") as usize;
    if version > MIGRATIONS.len() {
        return Err("Este banco foi criado por uma versão mais nova da Mesinha.".into());
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = begin(connection).await?;
        tx.execute_batch(sql).await?;
        run(&tx, "INSERT INTO schema_version VALUES (?)", args![index as i64 + 1]).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Sem `commit`, tudo o que foi feito nela é desfeito.
pub async fn begin(connection: &Connection) -> Result<Transaction, libsql::Error> {
    connection.transaction_with_behavior(TransactionBehavior::Immediate).await
}

pub async fn all(connection: &Connection, sql: &str, args: Vec<Value>) -> Result<Vec<Row>, libsql::Error> {
    let mut rows = connection.query(sql, params_from_iter(args)).await?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().await? {
        let mut item = Row::new();
        for column in 0..row.column_count() {
            let value: Json = match row.get_value(column)? {
                Value::Integer(value) => value.into(),
                Value::Real(value) => value.into(),
                Value::Text(value) => value.into(),
                Value::Null | Value::Blob(_) => Json::Null,
            };
            item.insert(row.column_name(column).unwrap_or_default().to_owned(), value);
        }
        found.push(item);
    }
    Ok(found)
}

pub async fn one(connection: &Connection, sql: &str, args: Vec<Value>) -> Result<Option<Row>, libsql::Error> {
    Ok(all(connection, sql, args).await?.into_iter().next())
}

/// Bytes da primeira coluna da primeira linha. As outras leituras trocam bytes por nada.
pub async fn blob(connection: &Connection, sql: &str, args: Vec<Value>) -> Result<Option<Vec<u8>>, libsql::Error> {
    let mut rows = connection.query(sql, params_from_iter(args)).await?;
    let Some(row) = rows.next().await? else { return Ok(None) };
    match row.get_value(0)? {
        Value::Blob(data) => Ok(Some(data)),
        _ => Ok(None),
    }
}

/// Devolve quantas linhas mudaram.
pub async fn run(connection: &Connection, sql: &str, args: Vec<Value>) -> Result<u64, libsql::Error> {
    connection.execute(sql, params_from_iter(args)).await
}

pub fn int(row: &Row, column: &str) -> i64 {
    row.get(column).and_then(Json::as_i64).unwrap_or(0)
}

pub fn string<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(Json::as_str).unwrap_or_default()
}

/// Número de uma coluna, ou 0 se a linha não existe.
pub fn number(row: &Option<Row>, column: &str) -> i64 {
    row.as_ref().map_or(0, |row| int(row, column))
}

/// Valores de uma consulta: `args![nome, 3]`.
macro_rules! args {
    ($($value:expr),* $(,)?) => { vec![$(libsql::Value::from($value)),*] };
}
pub(crate) use args;

#[cfg(test)]
mod tests {
    use super::*;

    async fn columns(connection: &Connection) -> Vec<Row> {
        all(connection, "SELECT m.name AS t, p.name AS c FROM sqlite_schema m JOIN pragma_table_info(m.name) p WHERE m.type = 'table'", vec![])
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn migrations_run_once_and_refuse_a_newer_database() {
        let connection = Builder::new_local(":memory:").build().await.unwrap().connect().unwrap();
        migrate(&connection).await.unwrap();
        let before = columns(&connection).await;
        assert!(before.len() > 80);
        migrate(&connection).await.unwrap();
        assert_eq!(before, columns(&connection).await);
        connection.execute("INSERT INTO schema_version VALUES (99)", ()).await.unwrap();
        assert!(migrate(&connection).await.is_err());
    }

    #[tokio::test]
    async fn a_dropped_transaction_leaves_nothing() {
        let db = Db::open(Place::Memory).await.unwrap();
        let connection = db.lease().await.unwrap();
        let tx = begin(&connection).await.unwrap();
        run(&tx, "INSERT INTO settings VALUES ('a', 'b')", vec![]).await.unwrap();
        drop(tx);
        assert!(one(&connection, "SELECT * FROM settings", vec![]).await.unwrap().is_none());
    }
}
