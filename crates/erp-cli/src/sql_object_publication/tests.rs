// SPDX-License-Identifier: MIT OR Apache-2.0
//! Synthetic models have no default records. Real PostgreSQL roles, no runtime SQL registration.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "fixture assertions"
)]
use super::*;
use erp_orm::{Orm, SUPERUSER_ID, StaticPolicy};
use erp_registry::{
    AddonDescriptor, FieldDecl, ModelDecl, RegistryBuilder, SqlBinding, SqlObjectDecl,
    SqlObjectManifest, SqlTableGrantDecl, SqlTableOp,
};
use erp_test_models::base_users;
use erp_testkit::Harness;
use std::sync::Arc;

mod stock_account;

static ADDON: AddonDescriptor = AddonDescriptor {
    name: "publish_fixture",
    depends: &["base"],
    exact_only: false,
};
static PRIVATE: ModelDecl =
    ModelDecl::new("publish_fixture", "publish_fixture.private").fields(&[FieldDecl::char("name")]);
static ORDINARY: ModelDecl = ModelDecl::new("publish_fixture", "publish_fixture.ordinary")
    .fields(&[FieldDecl::char("name")]);
static POLICY: SqlObjectDecl = SqlObjectDecl::table_grant(
    "publish_fixture",
    "insert",
    SqlTableGrantDecl::new(
        "publish_fixture.private",
        SqlBinding::Request,
        &[SqlTableOp::Insert],
    ),
);
static EXPECTED: SqlObjectManifest = SqlObjectManifest::new("publish_fixture", &["insert"]);

#[tokio::test]
async fn ordinary_grants_preserve_restricted_tables_and_owned_sequences() {
    assert_grants(false).await;
}

#[tokio::test]
async fn ordinary_grants_preserve_restricted_partition_children() {
    assert_grants(true).await;
}

async fn assert_grants(partitioned: bool) {
    let h = Harness::builder([&base_users::ADDON])
        .build()
        .await
        .unwrap();
    let owner = format!("{}_owner", h.db().name());
    let role = format!("{}_request", h.db().name());
    let admin = h.db().client().await.unwrap();
    let o = erp_sql::quote(&owner);
    let r = erp_sql::quote(&role);
    let protected = if partitioned {
        "CREATE TABLE publish_fixture_private(id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name varchar) PARTITION BY RANGE(id); CREATE TABLE publish_fixture_child PARTITION OF publish_fixture_private FOR VALUES FROM (MINVALUE) TO (MAXVALUE);"
    } else {
        "CREATE TABLE publish_fixture_private(id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name varchar); CREATE TABLE publish_fixture_child () INHERITS (publish_fixture_private);"
    };
    admin.batch_execute(&format!("CREATE ROLE {o} NOLOGIN; CREATE ROLE {r} NOLOGIN; GRANT USAGE, CREATE ON SCHEMA public TO {o}; {protected} CREATE TABLE publish_fixture_ordinary(id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name varchar); ALTER TABLE publish_fixture_private OWNER TO {o}; ALTER TABLE publish_fixture_ordinary OWNER TO {o}; GRANT ALL ON ALL TABLES IN SCHEMA public TO {o} WITH GRANT OPTION; GRANT ALL ON ALL SEQUENCES IN SCHEMA public TO {o} WITH GRANT OPTION")).await.unwrap();
    let registry = Arc::new(
        RegistryBuilder::new([&base_users::ADDON, &ADDON])
            .with_decls([&PRIVATE, &ORDINARY])
            .require_sql_objects([&EXPECTED])
            .with_sql_objects([&POLICY])
            .build()
            .unwrap(),
    );
    let mut config = h.db().config();
    config.options(format!("-c role={owner}"));
    let orm = Orm::builder(
        registry.clone(),
        erp_orm::pool::create_pool(config, 2).unwrap(),
    )
    .policy(StaticPolicy::AllowAll)
    .build()
    .unwrap();
    let options =
        SchemaSyncOptions::new().sql_roles(SqlRoleBindings::new().request_owned(role.clone()));
    for _ in 0..2 {
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        tx.reconcile_sql_object_grants(&registry, &options)
            .await
            .unwrap();
        grant_ordinary(&mut tx, &role, &registry).await.unwrap();
        tx.verify_sql_object_publication(&registry, &options)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let row = admin.query_one("SELECT has_table_privilege($1::name,'publish_fixture_private','INSERT'), has_table_privilege($1::name,'publish_fixture_private','SELECT'), has_table_privilege($1::name,'publish_fixture_private','UPDATE'), has_table_privilege($1::name,'publish_fixture_private','DELETE'), (has_table_privilege($1::name,'publish_fixture_ordinary','SELECT') AND has_table_privilege($1::name,'publish_fixture_ordinary','INSERT') AND has_table_privilege($1::name,'publish_fixture_ordinary','UPDATE') AND has_table_privilege($1::name,'publish_fixture_ordinary','DELETE')), has_sequence_privilege($1::name,'publish_fixture_private_id_seq','USAGE,SELECT'), (has_sequence_privilege($1::name,'publish_fixture_ordinary_id_seq','USAGE') AND has_sequence_privilege($1::name,'publish_fixture_ordinary_id_seq','SELECT'))", &[&role]).await.unwrap();
    assert!(row.get::<_, bool>(0));
    for index in 1..4 {
        assert!(!row.get::<_, bool>(index));
    }
    assert!(row.get::<_, bool>(4));
    assert!(!row.get::<_, bool>(5));
    assert!(row.get::<_, bool>(6));
    let child: bool = admin.query_one("SELECT has_table_privilege($1::name,'publish_fixture_child','SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')", &[&role]).await.unwrap().get(0);
    assert!(
        !child,
        "generic grants widened a restricted table through its inheritance child"
    );
    for grant in ["SELECT", "SELECT(name)"] {
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        tx.batch(&format!("GRANT {grant} ON publish_fixture_child TO {r}"))
            .await
            .unwrap();
        let error = tx
            .verify_sql_object_publication(&registry, &options)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), erp_fields::ErrorKind::Access);
        assert!(error.message().contains("undeclared descendant"), "{error}");
        assert!(error.message().contains("SELECT"), "{error}");
        tx.rollback().await.unwrap();
    }
    // Execute through the restricted identity, including the identity-column INSERT.
    admin.batch_execute(&format!("SET ROLE {r}; INSERT INTO publish_fixture_private(name) VALUES ('accepted'); RESET ROLE")).await.unwrap();
    admin
        .batch_execute(
            "DROP TABLE publish_fixture_child, publish_fixture_private, publish_fixture_ordinary",
        )
        .await
        .unwrap();
    admin
        .batch_execute(&format!("DROP OWNED BY {r}, {o}; DROP ROLE {r}, {o}"))
        .await
        .unwrap();
    drop(admin);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn ordinary_publication_excludes_exclusive_named_id_sequences() {
    static NAMED: ModelDecl =
        ModelDecl::new("publish_fixture", "publish_fixture.named").id_sequence("pub_named_ids");
    static NAMED_POLICY: SqlObjectDecl = SqlObjectDecl::table_grant(
        "publish_fixture",
        "restricted_id",
        SqlTableGrantDecl::new(
            "publish_fixture.named",
            SqlBinding::Definer,
            &[SqlTableOp::Insert],
        )
        .exclusive_id_sequence("pub_named_ids"),
    );
    static NAMED_MANIFEST: SqlObjectManifest =
        SqlObjectManifest::new("publish_fixture", &["restricted_id"]);
    let registry = RegistryBuilder::new([&base_users::ADDON, &ADDON])
        .with_decls([&NAMED])
        .require_sql_objects([&NAMED_MANIFEST])
        .with_sql_objects([&NAMED_POLICY])
        .linked(false)
        .build()
        .unwrap();
    let h = Harness::builder([&base_users::ADDON])
        .build()
        .await
        .unwrap();
    let mut tx = h.begin().await.unwrap();
    let role = format!("{}_named_request", h.db().name());
    tx.batch(&format!("CREATE ROLE {} NOLOGIN; CREATE SEQUENCE pub_named_ids; CREATE TABLE publish_fixture_named(id bigint DEFAULT nextval('pub_named_ids')); CREATE SEQUENCE pub_ordinary_ids", erp_sql::quote(&role))).await.unwrap();
    grant_ordinary(&mut tx, &role, &registry).await.unwrap();
    let row=tx.query("SELECT has_sequence_privilege($1::text::name,'pub_named_ids','USAGE,SELECT,UPDATE'),has_sequence_privilege($1::text::name,'pub_ordinary_ids','USAGE'),has_sequence_privilege($1::text::name,'pub_ordinary_ids','SELECT')",&[&role]).await.unwrap();
    assert!(!row[0].get::<_, bool>(0));
    assert!(row[0].get::<_, bool>(1));
    assert!(row[0].get::<_, bool>(2));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn reporting_projection_grants_follow_source_permissions_and_role_changes() {
    static HTAP: AddonDescriptor = AddonDescriptor {
        name: "account_htap",
        depends: &["base"],
        exact_only: false,
    };
    static SOURCE: ModelDecl =
        ModelDecl::new("account_htap", "account.move").fields(&[FieldDecl::char("name")]);
    static INSERT: SqlObjectDecl = SqlObjectDecl::table_grant(
        "account_htap",
        "restricted_move",
        SqlTableGrantDecl::new("account.move", SqlBinding::Request, &[SqlTableOp::Insert]),
    );
    static MANIFEST: SqlObjectManifest =
        SqlObjectManifest::new("account_htap", &["restricted_move"]);
    let registry = RegistryBuilder::new([&base_users::ADDON, &HTAP])
        .with_decls([&SOURCE])
        .require_sql_objects([&MANIFEST])
        .with_sql_objects([&INSERT])
        .linked(false)
        .build()
        .unwrap();
    let h = Harness::builder([&base_users::ADDON])
        .build()
        .await
        .unwrap();
    let mut tx = h.begin().await.unwrap();
    let first = format!("{}_first", h.db().name());
    let next = format!("{}_next", h.db().name());
    let a = erp_sql::quote(&first);
    let b = erp_sql::quote(&next);
    tx.batch(&format!(
        "CREATE ROLE {a} NOLOGIN; CREATE ROLE {b} NOLOGIN;
         CREATE SCHEMA erp_htap;
         CREATE TABLE public.account_move(id bigint, name text);
         CREATE TABLE public.account_move_line(id bigint);
         CREATE TABLE erp_htap.account_move(LIKE public.account_move);
         CREATE TABLE erp_htap.account_move_line(LIKE public.account_move_line);
         GRANT INSERT,SELECT(name) ON public.account_move TO {a};"
    ))
    .await
    .unwrap();
    let check = "SELECT has_table_privilege($1::text::name,'erp_htap.account_move','SELECT'),
                        has_table_privilege($1::text::name,'erp_htap.account_move_line','SELECT'),
                        has_schema_privilege($1::text::name,'erp_htap','USAGE')";
    grant_ordinary(&mut tx, &first, &registry).await.unwrap();
    let rows = tx.query(check, &[&first]).await.unwrap();
    assert!(!rows[0].get::<_, bool>(0));
    assert!(rows[0].get::<_, bool>(1));
    assert!(rows[0].get::<_, bool>(2));

    tx.batch(&format!("GRANT SELECT ON public.account_move TO {a}"))
        .await
        .unwrap();
    grant_ordinary(&mut tx, &first, &registry).await.unwrap();
    assert!(tx.query(check, &[&first]).await.unwrap()[0].get::<_, bool>(0));
    tx.batch(&format!("REVOKE SELECT ON public.account_move FROM {a}"))
        .await
        .unwrap();
    grant_ordinary(&mut tx, &first, &registry).await.unwrap();
    assert!(!tx.query(check, &[&first]).await.unwrap()[0].get::<_, bool>(0));

    grant_ordinary(&mut tx, &next, &registry).await.unwrap();
    let rows = tx.query(check, &[&first]).await.unwrap();
    assert!(!rows[0].get::<_, bool>(1));
    assert!(!rows[0].get::<_, bool>(2));
    assert!(tx.query(check, &[&next]).await.unwrap()[0].get::<_, bool>(1));
    tx.batch("ALTER TABLE public.account_move_line ENABLE ROW LEVEL SECURITY")
        .await
        .unwrap();
    grant_ordinary(&mut tx, &next, &registry).await.unwrap();
    let rows = tx.query(check, &[&next]).await.unwrap();
    assert!(!rows[0].get::<_, bool>(1));
    assert!(!rows[0].get::<_, bool>(2));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
