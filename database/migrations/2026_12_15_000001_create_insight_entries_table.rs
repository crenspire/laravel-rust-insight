use laravel::db::Transaction;

/// Creates the `insight_entries` table. The table and its migration name match the Laravel Go
/// package's, so both can share a database.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("insight_entries", |table| {
            table.id();
            table.uuid("uuid").unique();
            table.uuid("batch_id").index();
            table.string("type").length(32);
            table.string("family_hash").length(64).nullable().index();
            table.long_text("content");
            table.text("tags");
            table.timestamp("created_at").index();

            table.index(["type", "id"]);
        })
        .await
}
