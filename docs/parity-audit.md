# Algorithmic parity of the Rust ORM

## Recursive relations, 30 December 2026

`recursiveRelation` starts in Rust. Asqueel Python and JavaScript have no equivalent element, so there is no reference algorithm to compare. The declaration is in `grammar/rust-extensions.json`, apart from the Python export. When Python exports an element with the same name, the Python definition takes precedence. See [Recursive relations](recursive-relations.md) for the provisional rules.

`relation(insensitive=True)` has no effect on the joins in Python and Rust. The declaration accepts only a boolean, but the compilers compare the value with `"Y"`. Recursive relations follow the same marker.

## Search and generated columns, 18 December 2026

[Search parity](../tests/search_parity.py) runs 9 SQLite and 58 PostgreSQL
cases on each of the raw and Python-prepared TYTX models. The 134 comparisons
include 80 paired executions and 54 matching errors. The test compares named
SQL, bindings, input parameters, metadata, cursor names and ordered rows.
For the Python convenience methods it converts psycopg placeholders back to
named parameters before comparing the two plans.

| Stage | Rust implementation | Coverage |
| --- | --- | --- |
| Model | [Options](../src/declaration/prepare/options.rs) and [links](../src/declaration/prepare/options/links.rs) | Counter ordering, hierarchy and linked keys, local search, document catalog, vector size, profile signature and stale flag |
| SELECT | [Search](../src/select/search.rs) and [policies](../src/policies.rs) | Independent text and vector channels per SELECT, nested parameters, rank weights, headlines, source and parent visibility |
| Read composition | [Search helpers](../src/composition/search.rs) | ts_query, vector_query and hybrid_query with text fallback, reranking and reciprocal rank fusion |

Fusion selects two independently filtered candidate sets, deduplicates by
primary key, ranks each set and sums reciprocal positions with constant 60.
Pagination applies to the combined rows. Reranking retains text matches with
missing or stale vectors and sorts their distances last.

Run `python tests/search_parity.py` from the crate with the matching Python
checkout on PYTHONPATH. Set ASQUEEL_TEST_DSN to a disposable PostgreSQL
database with the vector extension installed to execute both PostgreSQL
plans. Without a DSN the script still compares PostgreSQL plans and executes
SQLite. SQLite rejects PostgreSQL search macros as in Python.

Scope is SELECT compilation from TYTX. The harness executes the two plans
through the same Python cursor driver. It does not exercise Rust-native
vector decoding, index DDL, embedding generation or write-time maintenance.

## Virtual relations and expressions, 18 December 2026

The [comparison](../tests/virtual_parity.py) gives both compilers the same
declarations from the local Asqueel 0.10.6 checkout, including its working
tree changes. Each of the 108 cases runs twice per database. Rust first
reads the raw TYTX recipe and then the output of Python
`prepare_source(config, options_first=True)`.
It compares named SQL, parameter values, consumed inputs, result column
metadata and error messages.
Both successful plans run on the same connection. Comparing cursor names and
rows by position preserves duplicate aliases. This isolates compilation from
the Rust fetch layer, which the SELECT comparison exercises separately.

| Database | Rust input | Executed pairs | Matching errors | Differences |
| --- | --- | ---: | ---: | ---: |
| SQLite | Recipe | 63 | 45 | 0 |
| SQLite | Prepared | 63 | 45 | 0 |
| PostgreSQL 17 | Recipe | 77 | 31 | 0 |
| PostgreSQL 17 | Prepared | 77 | 31 | 0 |

Derived stars quote non-word identifiers. A projected quantity named
`"id+1"` keeps its value 4 even when the row ID is 10.
[Model preparation](../src/declaration/prepare.rs) expands SELECT-visible
`sysFields` before ordinary fields, including logical deletion, drafts and
record pointers. Foreign keys inherit physical types and sizes until no
further changes occur. A composite with integer members stays numeric
and eligible PostgreSQL aggregates can share a lateral join.

Bag ordinals accept signed, spaced, underscored and Unicode decimal indices.
Malformed input follows the adapter's error order. Subquery tests cover
legacy options, sorted unknown keys and qualified diagnostics. Error
comparisons check messages. The virtual suite excludes write hooks. The search suite above covers
`#TSQUERY` and `#VECQUERY` separately.

The model resolves package types before expanding stars or formatting
composites. A field declared as `money` with base type `N` contributes
`"12.5::N"` to the composite. A package type based on `X` stays out of
the default star. The template checks cover shared symbols, conditional
blocks, escaped dollars, safe projections and strict WHERE clauses.

Alias metadata retains the original source and encryption mode, with
label overrides from the alias. Set operations require matching encryption
modes. These tests use opaque stored strings and exercise compiler checks.
They do not test key management or application-level decryption.

The cases cover child field parameters, nested SQL separators, repeated
projections, alias chains and inverse relations. Virtual aggregates resolve
each condition in its declaration scope, including direct table sources,
derived chains, parent expressions and parameter collisions. Cycles, missing
bases and interactive aggregates follow Python's error paths.

Computed columns include composites, scalar and aggregated subqueries,
and Bag values by path, attribute and position. PostgreSQL executes XPath
casts and XML serialization. SQLite rejects unsupported operations during
compilation. The [native builder test](../tests/virtual_parity.rs) also runs
a self-relation query on SQLite without Python.

## SELECT update, 16 December 2026

The [SELECT comparison](../tests/select_parity.py) runs 38 SQLite and 40
PostgreSQL queries and checks nine expected errors. It compares named SQL,
bindings, consumed inputs and rows. PostgreSQL placeholders are normalized.
The fixture has six children with IDs 6 through 11. When caller `coef=99`
is shadowed, the weighted sum is 255, the HAVING case returns 51 and the
inherited formula filter returns 30. The [Rust regression](../tests/select_parity.rs)
also checks these values without a Python installation.

All SELECT clauses use the same path dictionary and [binding allocator](../src/select/bindings.rs).
The tests cover grouped deletion marking, expressions, ordering, composite
and custom joins, navigation from derived queries, pagination, numbering,
locking and the base count branch. String and JSON aggregates compile
their child through SELECT before applying the dialect wrapper.

The [period comparison](../tests/period_parity.py) executes 2,562 valid
plans on SQLite and checks 234 expected errors. The boundary fixture
includes NULL, the work date, each bound and its adjacent calendar days.
Three additional standalone compiler cases check missing environment keys.

These checks cover the tested features. They do not prove equivalence for
arbitrary SQL, every virtual relation or every database type. Earlier sections
below retain the original audit findings for comparison.

## Macro update, 16 December 2026

The [macro comparison](../tests/macros_parity.py) uses the sibling Python
checkout (tested at `67abb22`). It covers 17 successful plans and 12 errors
per dialect. PostgreSQL placeholders are converted to named Rust syntax.
The comparison includes SQL, values, consumed inputs, environment keys and
Bag conversion directives. SQLite also checks converted XML rows against
Python. A separate PostgreSQL test executes the macros on a temporary table.

Both direct formulas and `#THIS` references resolve local dependencies through
the same field discovery step. This now covers `$id+1`. The conversion
of `#ENV` precedes `#TEMPLATE` and formula-local binding. Scalar and EXISTS
children use the SELECT compiler with the owner's alias and shared scope
counter. `#BAG` and `#BAGCOLS` record conversions at the outer level. Raw
driver rows and converted rows are separate Rust APIs. See the [usage
examples](../README.md#formula-macros-and-xml-columns).

The comparison does not establish parity for the whole SQL grammar,
all Python callbacks, or every PostgreSQL type. The original findings
below describe the earlier revisions.

## Original review

On 29 November 2026 the port reproduces several paths of Asqueel Python. Two basic parts still use narrower algorithms: the discovery of the expressions of the main SELECT and the expansion of formulas. A case such as `$double_amount * 2` goes through both paths with success. A virtual column declared as `$id+1` gets to the Rust compiler, and the compiler refuses it.

The review covers the modules in `src/` and the origin of the build grammar. The reference is the checkout `../asqueel`, revision `785ceb9`. The table keeps the correspondence read in the code apart from the coverage of the comparisons that ran. The features that are not yet available have no equivalence check.

## Composed reads (Asqueel 0.10.0)

This section uses a newer Python reference than the sections below: branch `develop` of asqueel-org/asqueel, revision `74c8f55`. Composition came with pull request asqueel-org/asqueel#83 (revision `59a1161`). Pull request asqueel-org/asqueel#85 (revision `02ca526`) changed written names and the order of the parts. The links below point to the files in the checkout `../pg-compiler`. The other sections still refer to revision `785ceb9`. They were not checked again against the new revision. [Composition Python](../../pg-compiler/src/asqueel/read_composition.py) · [Projected relations Python](../../pg-compiler/src/asqueel/projected_relations.py) · [PostgreSQL compiler Python](../../pg-compiler/src/asqueel/postgres_compiler.py) · [Composition Rust](../src/composition.rs) · [Compilers Rust](../src/compiler.rs)

The base compiler holds the algorithm. A backend compiler overrides only `output_name`, `set_operand` and `max_name_length`. The PostgreSQL compiler also sets `share_aggregates`. Rust keeps the Python names.

| Python | Rust |
| --- | --- |
| `QueryCompiler.compose_select`, `output_name`, `set_operand`, `max_name_length` | Trait `QueryCompiler` with the same default methods. `BaseQueryCompiler` is the Python base class. `Table::compiler()` selects the compiler from the dialect, as `adapter.read_compiler`. |
| `PostgresQueryCompiler`, `_PostgresContext.share_aggregates` | `PostgresQueryCompiler`: lowercase output names, `(sql)` operands, 63 bytes, `share_aggregates = true`. |
| `SqlQuery.query`, `_combine`, `union`, `unionAll`, `intersect`, `except_`, `__add__`, `__or__`, `__and__`, `__sub__` | `Table::sql_query`, `SqlQuery::query`, `combine`, `union`, `union_all`, `intersect`, `except`. The operators `+`, `\|`, `&`, `-` call the named methods. |
| `compile_composition`, `_Scopes.render` | `compile_composition`, `Scopes::render`. Each scope gets the prefix `readN_` for its parameters. Dynamic environment parameters keep their names. The FROM placeholder of a derived SELECT is replaced after the parameter renaming. |
| `_fields`, `_set_fields`, `_type_family` | `Scopes::fields`, `set_fields`, `type_family`, with the same errors. |
| `_origin`, `_origins`, `ColumnOrigin` | `origin`, `origins`, `ColumnOrigin`. The scope keeps two instances of one table apart. |
| `ProjectedRelation`, `_relation_at`, `common_relation`, `forward_edge` | The same names. `Relations::forward_edge` finds the forward relation of a column. |
| `_DerivedContext` | `Derived` and `Kind::Derived` in `SelectContext`: exposed columns, projected joins, WHERE parameter embedding, no row policies, no table order, refusal of many operations. |
| `projection` with `projection_paths` | `SelectContext::projection` and `output_name`. `ResultColumn.path` carries the projection path. |
| `projection_columns`: a written alias with capitals is quoted | `SelectContext::projection` and the aliases of SQL function terms in `SelectContext::compile` quote it. A lowercase alias does not change. On PostgreSQL the row keeps the written name. |
| `_Scopes.render(..., part=True)`: a part drops ORDER BY and the table order unless it has `limit` or `offset` | `Scopes::render(query, part)` with the same condition. A set operand and the inner query of a query on a query are parts. |
| `subquery`, `shareable_measure`, `child_expression`, `_render_measures`, `_join_measures` | `Formula::Select` and `SelectContext::subquery`, `shareable_measure`, `render_measures`, `join_measures`. |
| `select_plan` with `group_by` | The option `group_by` of `Table::query` and `SqlQuery`. |

To repeat the check, run the command below from the Rust checkout. `PYTHONPATH` must select a Python checkout at revision `74c8f55`. `ASQUEEL_TEST_DSN` selects the PostgreSQL test database. Without it, the script uses the defaults of the Python tests. The script creates a schema and drops it at the end. Both ports read the same rows. The script compares the SQL text, the parameters, the rows in database order, the counts and the error messages. On PostgreSQL the Python placeholders `%(name)s` become `:name` before the comparison. The Rust driver binds positional values at fetch time. [Parity script](../tests/composed_reads_parity.py) · [Rust output](../examples/composed_reads.rs) · [Native tests](../tests/composition.rs)

```sh
PYTHONPATH=<checkout at 74c8f55>/src ../asqueel/venv/bin/python tests/composed_reads_parity.py
```

The script covers the SQLite and PostgreSQL cases of `tests/test_composed_reads_backends.py` in 17 observations on each backend: the four set operators, nested set operations, a query on a grouped query, relations after a set operation, an ambiguous position, the two navigation errors, branch order and limit, written names alone and on a query, quoted names, shared aggregates, an ordered query alone and the parts without order. Each row carries its column names. On 2026-11-30 all 17 observations match on SQLite and on PostgreSQL. `cargo test --test composition` repeats the cases on SQLite against hand-written SQL and checks the PostgreSQL SQL forms without a connection.

Adaptations and branches that are not ported:

- **Same session.** Python and Rust refuse a set operation of two sessions when they combine the queries. Rust compares the `QueryEnvironment` and the dialect of the two tables. The error text is the same. The named methods and the operators return `Result`, so each set operation in Rust ends with `?`.
- **Value that is not a query.** Python `_combine` raises TypeError. In Rust the type of the argument excludes this case.
- **Count.** `SqlQuery::count` compiles the count of a composed query. The count of a base-table query has no port.
- **Projected relations.** Rust has single-column forward relations without collation and without case-insensitive joins. A relation with `join_on`, `cnd` or `between` gives an unsupported-feature error. Python reads its tokens. The Rust model declares no relation on an alias column, so the branch of `_origin` for that case does not occur.
- **Formula subqueries.** `formulaColumn(select=...)` accepts the keys `table`, `columns` and `where`. `#THIS.name` must name a physical column of the owner. `exists`, named `select_*` subqueries, method references, `cast` and `subQueryColumn` have no port.
- **Primary key terminals.** asqueel-org/asqueel#85 changed `fetchPkeys`, `fetchAsDict`, `fetchAsBag` and `fetchGrouped`. Rust has no such functions.
- **onUpdate_sql default.** asqueel-org/asqueel#90 takes the `onUpdate_sql` default of a relation from the adapter. The Rust relations do not record foreign key actions and the crate has no migration, so the change does not apply.
- **Other options.** Bag conversions, `for_update` and cached numbering in a composition do not exist in Rust. Cached numbering with `group_by` gives an unsupported-feature error. Rust gives no warning for an unused query keyword.

## Generated keys of sales.customer

The comparison follows the single physical key pipeline of Asqueel Python `785ceb9`. [CrudMixin](../../asqueel/src/asqueel/table_crud.py) · [WriteMixin](../../asqueel/src/asqueel/db_write.py) · [WriteCompiler](../../asqueel/src/asqueel/write_compiler.py)

| Python step | Rust behavior |
| --- | --- |
| `_insert_defaults` and `checkPkey` | After the partition guard, the model defaults fill the absent fields. A key that is present and is not NULL or an empty string stays, zero included. For `serial`, `serial4` or a declared SQL default, the record goes to the trigger with the received value. |
| `newPkeyValue` and `pkeyValue` | A method registered on the table can return a key or leave the record unchanged. For I/L/R the default generator runs the model query `max($id) AS last` in the current session, with its policies, and calculates `(last or 0) + 1`. For an empty record of the other types it generates a Genro ID. For a record with values it tries, in this sequence, `pkey_columns`, `__syscode` and a Genro ID for T/A/C with no size, size 22 or :22. |
| `prepare_record_data`, `_insert_sql`, `_insert_returning`, `_write` | The compiler omits NULL values without `sql_value`. It uses `DEFAULT VALUES` when no column is present. It emits `RETURNING` in declaration sequence for the values that the database sets, with the logical alias. The dispatcher adds the returned row to the record before `onInserted`. |

The shared generator `genro_toolbox::get_uuid()` ports the format of Toolbox Python. The prefix is `Z`. Nine base62 digits follow for the microseconds since 1 January 2025 UTC. Twelve digits follow from nine random system bytes in big-endian sequence. Four vectors with a fixed time and fixed entropy also check the carries and a time before the epoch. [Toolbox Python](../../../genro_ng/meta-genro-modules/sub-projects/genro-toolbox/src/genro_toolbox/uid.py) · [Toolbox Rust](../../../genro_ng/meta-genro-modules/sub-projects/genro-toolbox/rs/src/uid.rs)

Set `ASQUEEL_TEST_DSN`, then run `../asqueel/venv/bin/python tests/generated_keys_parity.py`. The test runs 41 inserts on PostgreSQL and 37 on SQLite. It creates the same tables again for the two ports. It compares each SELECT and INSERT, the named parameters, the PostgreSQL placeholders and positional values, the records of the triggers and of the caller, the errors and the stored rows. To compare the random IDs, Python reproduces the timestamp and a byte sequence that encodes the same random part as the Rust ID. The PostgreSQL sequence also advances on rollback. With the ORM strategy, two concurrent transactions can read the same maximum, as in Python. Composite physical keys need another branch of `pkeyValue`. [Generation](../src/hooks/keys.rs) · [Write](../src/hooks/physical.rs) · [Differential test](../tests/generated_keys_parity.py)

## PostgreSQL writes of sales.customer

The reference is Asqueel Python `785ceb9`, from `WriteMixin` to the DML compiler and to the session that owns the psycopg connection. Rust uses the same trigger cycle and the same commit algorithm for PostgreSQL and SQLite. [Python writes](../../asqueel/src/asqueel/db_write.py) · [Python DML compiler](../../asqueel/src/asqueel/write_compiler.py) · [Rust writes](../src/hooks/physical.rs) · [Rust session](../src/session.rs)

| Step | PostgreSQL port |
| --- | --- |
| Start of the transaction | Psycopg runs with autocommit off. The Rust driver sends `BEGIN` before the first statement, also for a SELECT. It uses the same connection until the transaction ends. |
| Insert, update and delete | The physical names come from the model. For insert, the cycle runs the field triggers and the table triggers, writes the changed values and gives the record to the next triggers. Update selects the key from old_record, from the explicit parameter or from the record. Delete keeps the original key also when a trigger changes the record. It checks that it deleted one row. |
| Protected snapshot | When the model needs a new read, the PostgreSQL adapter gets the lock with `SELECT … FOR UPDATE`. In the test an old old_record does not agree with the stored row. The refusal to change the protected field comes before the UPDATE. A second client checks the lock with `NOWAIT` and its release on rollback. |
| Commit, callbacks and errors | Before the commit, the observer reads the last published state. The writes of a callback after the commit start a new transaction. An immediate SQL error cancels all of the current transaction. A trigger error makes the transaction *rollback-only*. A server error during the commit discards the connection and the queues. After an explicit rollback the session can connect again. |

The test uses the Python model exported in TYTX and a temporary PostgreSQL schema. In **13 scenarios and 180 observations** it compares record, old_record, the sequence of triggers and callbacks, the reads of the session, the sorted rows that an independent observer sees, and the SQLSTATE of the server errors. A test trigger records the parametric statement that PostgreSQL receives and the physical row. Thus the test also compares the DML of the committed transactions.

From the Rust checkout, run `../asqueel/venv/bin/python tests/postgres_writes_parity.py`. Set `ASQUEEL_TEST_DSN` to a test database where the role can create a schema. The case covers a physical table with a single key and an ID that the caller supplies. The generated keys have their own test, described above. The connection uses the synchronous client `postgres` with `NoTls`. [Adapter](../src/postgres_session.rs) · [Native DML](../src/hooks/postgres.rs) · [Python oracle](../tests/postgres_writes_parity.py) · [Rust test](../tests/postgres_writes.rs)

## Write transactions on SQLite

The reference is the session of Asqueel Python `785ceb9`. Rust insert, update, delete and fetch receive the same `SqliteSession`. Two tables can be in the same transaction. The exclusive borrow in Rust prevents the end of the transaction while a write callback uses it. [Python session](../../asqueel/src/asqueel/application.py) · [Rust session](../src/session.rs)

| Python step | Rust implementation and check |
| --- | --- |
| `_execute_on_connection` and SQLite adapter | Each execution marks the session as pending. An ordinary SELECT leaves the connection outside a transaction. The first DML starts a deferred transaction. A read with a lock uses `BEGIN IMMEDIATE` when the connection is free, or an UPDATE without rows in an open transaction. |
| `_write_operation` | A model error or a trigger error makes the session *rollback-only*, also before the first statement. Fetch, writes and commit are refused until the rollback. |
| `_execution_failed` | A driver error during the statement or the fetch cancels all of the transaction. It keeps the SQL error and permits new work. |
| `_commit_connection`, `_rollback_connection`, `_finish` | The commit publishes all pending changes. The rollback discards them. You can repeat both when the session is free. A commit that fails on a deferred constraint discards the connection to the file. After an explicit rollback, `open(path)` opens the file again on the first access. When you close the session with pending work, the work is cancelled. |

To repeat the test, run `../asqueel/venv/bin/python tests/transactions_parity.py` from the Rust checkout. The 38 steps on `sales.customer` compare the result, the sorted rows that the session sees and the rows that a second independent connection reads. That connection stays open for all of the sequence. The case includes an error before and after the statement, an SQL error, a deferred constraint at commit, reuse and close. [Python oracle](../tests/transactions_parity.py) · [Rust run](../tests/transactions.rs)

The SQLite session also manages the callbacks described below. The routing by name is not ported yet. The PostgreSQL checks are described above. A connection given to Rust with `from_connection` keeps the configuration of the caller. It needs a new handle if the driver cannot complete the transaction.

### Callbacks before and after the commit

`SqliteSession::defer_to_commit` and `defer_after_commit` record the work on the session. The write triggers get the same queues from `TriggerContext::deferred`. In the port the queues contain Rust handles and are next to the JSON values of the environment. `clear_current_env()` discards both. The closure can capture the positional arguments. To collect JSON keywords on the same call, use again a `DeferredCallback` with the same `_deferredId` and update the shared map that `defer` returns. [Rust queues](../src/deferred.rs) · [Python session](../../asqueel/src/asqueel/application.py)

| Python function | Decision ported to Rust |
| --- | --- |
| `_defer`, `_drain_deferred` | One Bag for each phase. The next block is the minimum by lowercase label. For equal labels, the insertion sequence applies. Each block runs to its end in registration sequence. The key uses the identity of the callback and the ID, with a new UUID if no useful ID is present. The callback is removed before the call. After a success, the session is checked. A new registration with the same key is deleted, unless recursion is enabled. |
| `_invoke_deferred` | While the queue runs, `onCommittingStep=True` and the name of the main connection are visible. At the exit, the previous context comes back, also after an error. |
| `_commit_pending` | While pending work exists, it runs the queue before the commit, checks the session and the errors that `deferred_raise` collected, does the SQLite commit, then runs the second queue. A write in the callback after the commit starts one more cycle. A commit without work leaves the waiting queues as they are. |
| `_execution_failed`, `_finish` | An error before the commit needs a rollback. After the commit, the previous work stays published. If the callback started a new transaction, you must cancel it. If no work is pending, the callbacks after the commit stay available for the next commit with work. An SQL error that the callback catches still stops the cycle. Rollback and the failed driver commit discard the queues. |

The differential test opens a second connection on the same file for all of each scenario. The caller inserts one row and the callback before the commit inserts one row. The observer first reads `[]`, then `[1, 2]` in the callback after the commit. That callback inserts row 3. The other callbacks of the same phase still see `[1, 2]`. When `commit()` returns, the observer reads `[1, 2, 3]`.

To repeat the 211 observations in the 24 scenarios, run `../asqueel/venv/bin/python tests/deferred_parity.py`. The comparison covers sequence, duplicate keys, changes and replacements of the queues during the run, recursion, errors before and after the commit with and without new writes, a deferred SQLite constraint and reuse after rollback. [Python oracle](../tests/deferred_parity.py) · [Rust run](../tests/deferred.rs)


## Update of the policy port

The section with the cross-checks below keeps the results from **before** this change. On the updated checkout these items agree: the policies of the main SELECT, the table order that the cache also uses, and the partition checks on the SQLite physical writes with a single key. The comparison starts from `_TreeContext.select_plan`, `select_policies`, `WriteMixin` and `WriteCompiler` of the same Python revision.

- **Reads.** The compiler adds, in this sequence, the explicit WHERE, the partition, the logical deletion and the drafts. The current partition has priority over the list of permitted partitions. The flags `ignore_partition`, `exclude_draft` and `exclude_logical_deleted` are implemented, with the projection `_isdeleted` for `"mark"`. The root SELECT uses the model order when the caller omits `order_by`. [Python](../../asqueel/src/asqueel/compiler.py) · [Rust](../src/policies.rs)
- **Parameters and session.** The plan keeps the names of the environment values to read again. Preparation and execution stay two steps. An explicit binding can have the value B in the plan, and the fetch can use A from the active partition. The test changes the tenant between compilation and fetch. Rust shares the environment among the tables created with the same `QueryEnvironment`. The expansion of list parameters follows the related Python adapter for SQLite and PostgreSQL. [Rust preparation](../src/sql_parameters.rs) · [Read environment](../src/environment.rs)
- **Writes.** For insert, the partition is checked or set before the triggers, and checked again when the statement is prepared. For update or delete with an active partition, the row is read again by key, with a write lock, before the operation is permitted. The WHERE of the statement includes the partition constraint. For update, the row is also read again when protected columns are present. The tests check the refusal to change an unmodifiable field and the rollback when the trigger after the insert fails. [Python](../../asqueel/src/asqueel/db_write.py) · [Python guards](../../asqueel/src/asqueel/write_compiler.py) · [Rust guards](../src/hooks/policy.rs) · [Rust writes](../src/hooks/physical.rs)
- **Check.** `tests/port_review.py postgres sqlite --check-policies` compares the plan SQL, the parameters, the environment keys and the sorted rows. On SQLite it also compares the prepared SQL, the errors and the table after seventeen write operations. On PostgreSQL it checks the window and the user of the cache catalog. The read environment and the environment of the write dispatcher stay separate. The check of the generated keys is described above. The later port of the SQLite transactions is described above.

## Cross-checks on all of the port before the policy change

The second review uses the same Python recipe serialized in TYTX and the same data, read by the two ORMs. For the SQLite writes, the two clients start from independent copies of the initial state. The reference is Asqueel Python `785ceb9`. The Rust code is the local checkout, with the changes after `ff21e4f`. The matrix adds **25 queries for each backend**, a builder test, and a sequence of SQLite writes or a PostgreSQL cache test. Of 27 selected comparisons, 21 are different on PostgreSQL and 22 on SQLite. The cases were selected to test suspect branches, so the count applies only to this set.

### Differences that change data or rows without an error

| Reproduced case | Asqueel Python | Asqueel Rust | Cause in the port |
| --- | --- | --- | --- |
| Query on an imported model with drafts and logical deletion | IDs `[1, 2]` | IDs `[1, 2, 3, 4]` on both databases | Python adds the implicit predicates before the field discovery. Rust applies only the explicit WHERE. [Python](../../asqueel/src/asqueel/compiler.py#L1024) · [Rust](../src/select.rs#L629) |
| The same query with `current_tenant="A"` | Only ID `1`, with `env_current_tenant="A"` | Still four IDs, with the record of tenant B. The plan map is empty. | The Rust trigger context is separate from the compiler. Also an explicit WHERE `$id=:env_audit_id`, with the session value 2 in Python, gives `[2]` in Python and `[]` in Rust, which prepares `NULL`. [Python partition](../../asqueel/src/asqueel/compiler.py#L1007) · [Rust preparation](../src/sql_parameters.rs#L8) |
| Direct relation with `join_on="$entry_id=@entry_id.id AND $id>1"` | The related value of the two rows is `[NULL, 1]` | `[1, 1]` on both databases | Rust records that the condition is present, but emits only the equality of the keys in the scalar join. For the aggregate on the inverse of the same relation, both refuse the request with the same message. [Python](../../asqueel/src/asqueel/compiler.py#L463) · [Rust](../src/select.rs#L232) |
| Collision between the projected physical column `_plain_id_id` and the path `@plain_id.id` in the WHERE | The projected value is `1` in both rows | It is `99` in both rows | In Python the path found in the WHERE replaces the entry in the shared map of the clauses. In Rust the WHERE normalizes its names separately from the projection. This case makes the limit of the previous port of the symbolic WHERE more precise. [FieldReferences](../../asqueel/src/asqueel/_legacy_sql.py#L65) · [WhereClause](../src/select/where_clause.rs#L67) |
| Table with `order_by="$id DESC"`, query without an explicit order | `[3, 2, 1]` | The SQL omits ORDER BY on both databases. The observed order is `[1, 2, 3]`, and the database can change it. | `select_plan` reads the attribute on the model of the root. The Rust compiler reads it for the child rows in some aggregates, but uses only the argument of the main query. [Python](../../asqueel/src/asqueel/compiler.py#L776) · [Rust](../src/select.rs#L598) |
| PostgreSQL cache of the same table with an active application user | Count 3, first window `[3, 2]`, user `review-user` | Count 3, first window `[1, 2]`, catalog user `NULL` | The implicit order is also missing in the numbering of the snapshot. The Rust insert into the catalog omits the user, and the related session context is missing. [Python numbering](../../asqueel/src/asqueel/compiler.py#L897) · [Python creation](../../asqueel/src/asqueel/cached_fetch.py#L119) · [Rust catalog](../src/cached_fetch.rs#L152) |
| Escaped colon in the query text, comparison of `'\:literal'` and `':literal'` | Three rows | No row on both databases | The Python preparation protects the colon and then puts it back. The executable Rust text keeps the backslash. This step is different from the escape in the **value** of a binding. [Python adapter](../../asqueel/src/asqueel/adapters/base.py#L149) · [Rust](../src/sql_parameters.rs#L8) |

### SQLite writes and transaction limits

The tests use the public entries `table.insert/update/delete` and `WriteHooks::*_sqlite`. A second connection checks the visibility and reads the stored values.

| Test | Python | Rust |
| --- | --- | --- |
| Update of the draft of a tenant B record with tenant A active | Refuses the change, the value stays 0 | Stores 1 |
| Update of the column `code` declared `unmodifiable=True` | Keeps `original` | Stores `changed` |
| Insert with a table trigger `onInserted` that raises an error | The trigger is called. After the rollback the row is absent. | The callback registration is accepted, the insert succeeds and the row is present. |
| Insert on a connection that starts without an explicit transaction | Before the commit a second connection sees 0 new rows | At the return it already sees 1 row. The release of the outer savepoint ends the SQLite transaction. |
| Insert, then delete with an error in the post-delete trigger, in the same transaction | The commit is refused. After the rollback the previous insert is cancelled. | The savepoint cancels only the delete. The outer commit succeeds and the previous insert stays. |
| Integer key omitted in the insert | Generates the key | At the time of the cross-check it needed an explicit key. The case now agrees. |
| Text `r"\$id"` in a write | Stores `$id` | Stores the backslash with `$id` |

At the time of this cross-check, Rust used one savepoint for each operation. The session port described above corrected the visibility of the first insert and the commit after an error. Both accept a simple update on a key that does not exist. [Python pipeline](../../asqueel/src/asqueel/db_write.py) · [Python transactions](../../asqueel/src/asqueel/application.py) · [Rust writes](../src/hooks/physical.rs)

### Surface of the model and of the compiler

This section records the earlier compiler comparison. For the current raw
compiler see [Parol validation](parol.md). Collection projections now require
`aggregate()`. The historical `aggr()` spelling is rejected. The separate
`subQueryColumn(aggr=...)` argument remains valid.

- **Builder and relations.** In Python, a second call of `group.column("city")` with the same declaration returns the same node. The Rust builder refuses the duplicate. In the Python model tree, the alias of a column with a relation inherits the forward path. In the case `@link.id`, Rust reports a missing relation. [Python inherited relations](../../asqueel/src/asqueel/object_tree_relations.py#L127) · [Rust registry](../src/relations.rs) · [Rust builder](../src/declaration/builder.rs)
- **Expressions and aggregates.** In Python, `$id+1` works as a formula and in `@items.aggr(sum($id+1) AS total)`. In the second case the totals are `[5, NULL, NULL]`. Rust refuses both expressions. Other reproduced cases are the projection with `COALESCE`, the order by a projected alias and `NULLS LAST`, the omitted projection or `*`, `$pkey` and `addPkeyColumn`. GROUP BY was also different. After the port of `group_by` for the composed reads, the case agrees on both backends. [Rust SELECT](../src/select.rs) · [Expressions in aggregates](../src/select/many/row_source.rs)
- **Adapter.** With `WHERE $id IN :ids` and `ids=[1,3]`, Python expands the bindings and returns the IDs 1 and 3. Rust needs a scalar, also on PostgreSQL. `ILIKE` agrees on PostgreSQL. On SQLite, Python adapts the operator, and Rust gets to the driver with a syntax error. [Python preparation](../../asqueel/src/asqueel/adapters/base.py) · [Python SQLite adapter](../../asqueel/src/asqueel/adapters/sqlite.py) · [Rust binding](../src/select.rs)
- **Positive checks.** On both backends these items agree: explicit order, WHERE with a field parameter, count and JSON on the simple inverse, and the refusal of the aggregate on the inverse with a custom condition. The old suites on model, query, context and nine write operations with a trigger trace passed again. On PostgreSQL, the relation comparisons, the sixteen dbSelect tests and the materialization of 500,000 rows with the read of the last window also passed. These tests use data that is different from the divergence cases.

### Repeat the matrix

`ASQUEEL_TEST_DSN` must point to a **test** PostgreSQL. Its role must be able to create the temporary database that the Python fixture uses for the cache catalog. SQLite uses temporary files. The JSON report includes the plan SQL, the plan and prepared parameters, the rows or the error, and the observations on the writes. Without `--check` the runner gives the inventory. With `--check` it stops with an error while differences exist. [Python runner](../tests/port_review.py) · [Rust probes](../tests/port_review.rs)

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/port_review.py postgres sqlite --output /tmp/asqueel-port-review.json
```

## The WHERE with symbolic parameters

1. Python reads the values in insertion sequence. For a string that starts with `$`, it looks for the **full** name among the physical and virtual columns. For `@`, it looks for the first segment among the relations of the current table. Thus `$id + 1` stays text, and `@parent_id.id + 1` becomes an expression. An existing relation with an unknown last field gives an error during the resolution. Rust does these checks on the model and keeps the sequence of the parameters. [Python, embed_field_parameters](../../asqueel/src/asqueel/_legacy_sql.py) · [Rust, embed_field_parameters](../src/select/where_clause.rs)
2. Before the resolution, Python replaces, in the WHERE only, each `:name` that a character outside the word or the end of the string follows. It keeps the delimiter. This step also applies between quotes. An input is consumed when it is replaced, and the original value stays in the plan. The field discovery reads the local names first and then the relation paths. The next step on the ordinary SQL bindings skips quoted text and comments. [Python, select_plan](../../asqueel/src/asqueel/compiler.py) · [Rust, compile_select](../src/select.rs) · [Rust binding scanner](../src/sql_parameters.rs)
3. The plan and the executable query have different observable parameters. If the caller gives `r"\$id"`, the plan keeps the backslash and the adapter removes the first character. The query looks for the text `$id`. An ordinary string or an unknown reference stays a value of the placeholder. If the same symbolic input is also in the projection or in the order, it keeps its value in those clauses. An explicit parameter that is not used stays in the map. An ordinary placeholder without a value gets `NULL` in the preparation. [Python, prepare_arguments and prepare_sql](../../asqueel/src/asqueel/adapters/base.py) · [Rust, plan_query and query](../src/query.rs)
4. SQLite binds the values to the slots of its statement. PostgreSQL receives positional placeholders in the sequence of first occurrence and uses the same slot again for repeated names. The test also compares the SQL text and the sequence of the values after the psycopg conversion for the PostgreSQL protocol. The conversion of the values to the driver types stays specific to the library. [PostgreSQL adapter](../src/postgres_fetch.rs) · [SQLite adapter](../src/sqlite.rs) · [Executable comparison](../tests/where_parity.py)

The end-to-end comparison uses 26 valid queries and three errors on each database. It includes renamed physical columns, virtual columns, references with more than one step, a one-to-many inverse, `NULL`, escapes, quotes, spaces, Unicode parameter names, shared prefixes and replacements that add a new placeholder. The oracle also compares the intermediate SQL and the consumed names on 20 vectors of the Python suite. Of the 22 original vectors, two need Python `bytes` (valid and not valid UTF-8). The public bindings of `kw!` are JSON values and do not distinguish a Python buffer from an array. The WHERE equivalence checked here applies to ordinary parameter names and to the field types that the Rust model supports.

## Review of the existing paths

| Path | Python reference algorithm | Result in the port and limit |
| --- | --- | --- |
| Grammar, declarations and builder | `SqlDatabaseConfig.to_grammar`, node configuration and recipe composition | The build now includes the direct export of the Python checkout, which you can check byte by byte. The copy used before was different in the definitions of `packages` and `cachedFetch`. The Rust builder applies its own list of supported attributes, creates the implicit collections and sets the ordinals of the colgroups. The Bag parity is checked for the sales model. The full export alone does not extend the accepted attributes. [Builder](../src/declaration/builder.rs) · [Validation](../src/declaration.rs) · [Export check](../tests/python_grammar.py) |
| Physical model and relations | `DbModel`, `DbTableObj`, joiner registration in `object_tree_relations.py` | Rust resolves logical and physical names, records the two directions of the joiner and uses `one_one` to tell the inverses apart. The explicit validation of the references and the load of the related tables have different entry points. Composite keys and virtual relations still need the port of their Python branches. [Load](../src/lib.rs) · [Relation registry](../src/relations.rs) · [Reference validation](../src/declaration/references.rs) |
| Main query and projection | `SqlQuery.compiled`, `select_plan`, `FieldReferences`, `projection_columns`, `expand_columns` | `Table::query` compiles immediately. `SqlQuery` keeps the options and compiles on request, as the Python `SqlQuery`. Rust uses the join again for the same path and start alias. It keeps the sequence of the projection aliases when the last expression replaces a previous one. The WHERE uses the text discovery of the references. The main projection and order still use an extractor based on terms. The default projection, the main `*`, the logical `$pkey` and `addPkeyColumn` are missing. The tests on SQL and order cover the paths with more than one step and the duplicate aliases. [Rust SELECT](../src/select.rs) · [Relation comparison](../tests/multihop_parity.py) |
| Formulas and scope | `get_field_alias`, `formula_definition`, `formula`, `SqlBindings.child` | Rust follows aliases and dependencies, checks the cycles and keeps the join aliases. For method formulas it manages callbacks and local parameters. But the recognizer `formula_parts` isolates only one operand or path and recognizes the multiplication of the ported cases. Python reads all of the formula text and applies templates, bindings and subqueries. The eighteen SQLite tests on relations and formulas cover a subset. [Rust formulas](../src/select.rs) · [SQLite oracle](../tests/invoice_query_parity.py) |
| Inverses and aggregates | `_find_relation_alias`, `expand_many_operations`, `many_aggr`, `_compile_many_column`, `_many_aggregates.py` | For physical joiners, Rust tells a scalar step from a collection, compiles a correlated child SELECT, and applies order and aggregation in its scope. The tests cover count, sum, avg, min, max, join and to_json. The parsers of the inner expressions and the construction of the child scope are specific to these cases. Virtual joiners and custom conditions are not general. On PostgreSQL the relation suite compares 54 valid plans, 21 compilation errors and three model errors. [Dispatch](../src/select/many.rs) · [Child rows](../src/select/many/row_source.rs) |
| dbSelect search | The Python consumer `AsqueelSelect` builds the search predicate and passes it as `where` | The Rust example builds the same predicates and passes them as `where`. The query has no search option. The PostgreSQL comparison covers three lookups and thirteen searches. [Example](../examples/db_select.rs) · [Comparison](../tests/db_select_parity.py) |
| Fetch and driver | `SqlQuery.fetch`, `adapters/base.py`, SQLite and PostgreSQL adapters | It runs the statement and reads the rows in cursor sequence. Rust returns an ordered map on SQLite and a native row on PostgreSQL. The result metadata and the conversions of all Python types are partial. The Python adaptations for lists, environment and dialect-specific operators need their own checks. [Fetch](../src/fetch.rs) · [SQLite](../src/sqlite.rs) · [PostgreSQL](../src/postgres_fetch.rs) |
| Fetch with a destination | `cached_fetch.py`, `rowidx_column` and PostgreSQL catalog | The port has stable numbering, materialization in the database, transactional replacement, count and read by window. The test with 500,000 rows compares the two snapshots and the last ten rows. The search and new-order options of an existing snapshot are not in the Rust surface. [Cache](../src/cached_fetch.rs) · [Comparison](../tests/cached_fetch_parity.py) |
| Triggers, methods and context | `db_write.py`, `table_triggers.py`, `triggers.py`, `tempEnv` | Rust records the callbacks explicitly, gives record and old_record to the implemented triggers and puts back the context with a scope. The SQLite case checks the value that the trigger reads and the restore after an error. The Python method registry, the session objects and the trigger stack have a larger surface. [Rust dispatcher](../src/hooks.rs) · [Context comparison](../tests/context_parity.py) |
| Writes | Pipeline in `db_write.py`, preparation in `write_compiler.py`, completion in `application.py` | The three SQLite and PostgreSQL entries use the session transaction and the parameter preparation. The customer cases compare the trigger sequence, old_record, the rows and the visibility from two connections. The generated key case also compares the executed DML and the returned records. [Writes](../src/hooks/physical.rs) · [Session](../src/session.rs) |

## Priorities from the review

For the writes, the composite physical keys are still open. In the compiler, the custom conditions of the scalar joins are not ported yet.

The compiler still has duplicate logic to resolve the expressions. The next port of the compiler should start from `FieldReferences`, `split_sql`, `template_replace` and `SqlBindings` as components that projection, WHERE, order and formulas share. The Python oracles already cover cases that show differences, such as CAST with an inner AS, expressions with more than one field and alias collisions. The later phases of `select_plan` that are not ported include the primary key expansion, HAVING and macros. GROUP BY and the row policies are ported. A full check of these branches needs their implementation. Migration and schema alignment have a separate engine.

## Repeat the WHERE check

From the Rust checkout, with the venv of the Python repository and a test PostgreSQL, the command creates the comparison data in a dedicated temporary schema on PostgreSQL and in a temporary file on SQLite. `ASQUEEL_TEST_DSN` must point to the test database.

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/where_parity.py postgres sqlite
```
