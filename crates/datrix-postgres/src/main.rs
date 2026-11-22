// Plugin executable: serves this driver over the Datrix plugin protocol.
fn main() {
    datrix_plugin_api::serve(&datrix_postgres::PostgresDriver);
}
