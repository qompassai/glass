-- Compile-time database seed for the glass server build.
--
-- src/database.rs uses sqlx `query!` macros, which open the database
-- named by DATABASE_URL at compile time and validate every query
-- against its live schema. A clean checkout has no database file
-- (db*.sqlite3 is gitignored), so `cargo build` fails with sqlx
-- error code 14 ("unable to open database file") until the schema
-- below exists. The DDL is copied verbatim from
-- `Database::create_tables` in src/database.rs; if that function
-- changes, this file must change with it. The harness seeds a
-- throwaway copy per run and points DATABASE_URL at it for the
-- server build; it never touches a deployment database.
create table if not exists peer (
    guid blob primary key not null,
    id varchar(100) not null,
    uuid blob not null,
    pk blob not null,
    created_at datetime not null default(current_timestamp),
    user blob,
    status tinyint,
    note varchar(300),
    info text not null
) without rowid;
create unique index if not exists index_peer_id on peer (id);
create index if not exists index_peer_user on peer (user);
create index if not exists index_peer_created_at on peer (created_at);
create index if not exists index_peer_status on peer (status);
