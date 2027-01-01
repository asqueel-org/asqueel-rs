# Generating and testing the expression parser

The canonical source is `asqueel/docs/guide/expressions.ebnf` in the sibling Python checkout. Refresh the distributable input with
`cp ../asqueel/docs/guide/expressions.ebnf grammar/expressions.ebnf`.
The build checks the two files byte for byte when both are available. The CI grammar job also compares against asqueel-org/asqueel. Set ASQUEEL_GRAMMAR_REF to the matching upstream revision when it differs from the default branch. The source must be present in that revision for the CI check to pass.

A standalone crate needs only its bundled input and Cargo dependencies. The build script converts the EBNF to `OUT_DIR/asql.par` and `terminals.rs`, then calls the pinned Parol builder. It generates Rust code in OUT_DIR without invoking Python or an installed Parol CLI. Recovery is disabled. See `tests/parol_generation.rs` for deterministic conversion and `tests/support/parol_mutation.py` for a standalone rebuild, byte-for-byte regeneration of the parser and AST, a deliberately stale copy and a changed count argument.

## Grammar and nodes

The converter preserves alternatives, grouping and postfix quantifiers. Six synthetic entry terminals select the clause. The generated PRODUCTIONS table maps Rust names to source rules. ChoiceResult and ChoiceOption disambiguate Rust type names. Path repetition is left recursive so a dot can introduce either the next edge or a terminal field. TERM_COMMA distinguishes an ordering continuation from the next option of a selector.

The contextual lexer assigns fixed-width terminal codes to original byte ranges. It recognizes relation paths, reserved calls, parameters and macros separately from opaque SQL words, operators, comments and quoted literals. A SQL_TOKEN can carry SQL syntax that only a backend can validate. PostgreSQL casts and operators such as @@ and @> are distinct from Asqueel parameters and paths. Quoted selector ordering is a separate embedded expression. The public columns API accepts a trailing separator before the parser is called.

A Postfix is an Atom with zero or more Slice nodes. The lexer emits the slice terminals only if the bracket immediately follows a logical operand, a literal or a closing parenthesis. The bracket must contain one integer or one interval of integers. All other brackets stay native SQL tokens. The module select/many/text_slice.rs finds the operand type and renders the slice. See [text slices](text-slices.md).

The generated parser drives a TreeConstruct visitor. The visitor records rule spans and builds the syntax nodes consumed by select/many/syntax.rs. Scalar, Exists and Choice become owner-relative scalar reads. Bundle groups measures and pivot specifications. Owner references resolve against the enclosing SELECT while nested relation arguments keep their own owner. Field and Related feed name resolution. The SQL compiler also handles macro expansion, parameter scopes and dialect-specific output. The diagnostics for rejected spans never return a plan. The removed aggr() call remains invalid. The subQueryColumn aggr attribute is independent of the call syntax.

Each parse returns a clause root. Projection, sort, term and selector option nodes can share a starting token with their children. They are reconstructed from the postorder reductions before lowering. Wildcard expansion reads the projection node. Sort direction and NULL placement come from their suffix nodes. The inspector flattens these structural nodes for wire compatibility.

Scalar calls retain their operation and operand nodes. A nonempty OperandOpt reduction marks DISTINCT. Bundle items distinguish measures, pivots and one optional ordering. Each measure gives one column, and its alias follows the call. Pivot dimensions retain the field and the optional extraction part. Domains distinguish a pair of integer range bounds from a list of integers or quoted labels. Each generated bucket carries its dimension, extraction inputs and value until the SQL dialect is known. Dependency reporting reads the operation and dimension directly from the semantic representation.

In raw mode, explicit scalar operands and selector result paths are lowered from their original nodes in the child SELECT. The compiler relocates byte spans over the generated aggregate function, DISTINCT prefix or leading field marker. It retains the aggregate scope so a nested selector on SQL Server is resolved before aggregation. Generated projections for COUNT(*) and EXISTS need no parse. The trace marks this work with `reuse projection begin/end`. It counts these events separately from parser visits, requires one matching pair per compiled explicit scalar call, selector or EXISTS in the corpus, and rejects new parser reductions inside the pair. Reused nodes do not provide independent clause evidence. Implicit single-row paths retain the suffix after the first single-row edge. A remaining related path can itself cross another single-row edge. The suffix has no independent grammar proof. A plain leaf is resolved against the child model during field discovery.

Selectors retain the generated Selector, SelectorGroup, Options and Terms nodes. The semantic handler takes the operator and its argument group from the selector node. Only the bare @ form accepts an empty argument list. Selector terms keep their expression nodes when the compiler adds a direction, NULL placement and tie breakers. For EXISTS and unquoted selector conditions only the generated base correlation is parsed in the child. The retained predicate is relocated into the combined expression. Both parts participate in owner resolution, search binding and lowering, in that order. Nested calls bind their own owners. Quoted selector options still require their first expression parse after decoding. The collection tests exercise these cases with empty owners, nested filters, grouped projections and a rejected reference to a field on the wrong owner. The corpus trace checks account separately for implicit paths, order terms and conditions. The SQLite collection trace also exercises implicit paths absent from the corpus.

For `aggregate()`, every emitted measure carries its input through the ordinary or projected relation, including copies made by a pivot. A numeric argument keeps its expression node. The two arguments of a text sum move to the byte positions of value and separator in the generated projection. Nested Columns nodes supply the lists for JSON and XML. An omitted list expands the wildcard from the target model. The same representation carries `subQueryColumn(aggr=...)` arguments. The trace marks measure reuse separately with `reuse measure begin/end`. For successful corpus plans the number must equal the generated measure count, including pivot expansion. Each child event must come from an existing reduction. No new parser entry or independent coverage credit is allowed inside the pair.

Raw projection lowering takes the alias delimiter from the syntax tree. Quoted literals retain spaces, punctuation and newlines even where Python normalizes them. Formula slots are created only for actual NamedQuery and Owner nodes. A correlated child binds owner expressions on its predicate tree before lowering. This avoids parsing substituted parent SQL. Dollar templates still expand inside quotes as required by the Python legacy tests. Raw field substitution skips comments. The SQLite and PostgreSQL raw_collections tests cover these cases, including a literal which resembles a subquery and a genuinely unused declaration.

With ASQUEEL_PAROL_TRACE set, each interpreted node records its exact postorder subtree. A direct event marks a successful operation on that node. An inside event records a reduction contained by that operation. Neither is counted for SQL_TOKEN. Clause-level plan witnesses remain separate from both forms of evidence. A plan must contain the same full ordered sequence of reductions as the isolated probe, including its clause entry. Every branch of a directly handled production must have direct evidence with PostgreSQL parity.

## Reproducing the coverage matrix

Run from the crate root with an empty scratch directory in LOG and ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL fixture with pgvector. Activate the sibling Python environment, then run the standalone build test and the integrated PostgreSQL checks. The script locates the Cargo output directory and binary and prepares all the files needed by the matrix and trace checks.

```sh
python3 tests/support/parol_mutation.py
tests/support/check_parol.sh
```

The matrix joins the generated reductions, syntax probes, compiler trace and database outcomes by case number. Empty branches and repetition helpers are visible individually. A matching reduction in a successful plan provides an execution witness. It does not prove that the branch alone caused the result. Negative contexts are reported separately. An invalid expression rejected before a reduction does not count as a visit. PostgreSQL checks use temporary tables and a rollback, with empty collections, populated collections and ties. The official suite separately compares result values and metadata.

For the 159 internal probes all 214 generated alternatives were visited and had a token mutation rejected. Of these, 213 occur on the PostgreSQL path matching Python. SQL_TOKEN is excluded. The trace distinguishes 92 alternatives with direct handler actions from the 203 with direct or nested evidence outside mere containment in a clause. The separate clause column covers 213 alternatives. Native-only clauses do not generate logical actions. Sixteen branches have additional structural checks, including six already covered by a surrounding action. Eleven Atom alternatives require a unique immediate child with a direct typed action in the same trace. The Parameter alternative checks that the single named input occurs in the SQL, declared inputs and bindings across nine probes. A negative test replaces the placeholder with a constant without changing the contract. Four group and order list alternatives require the emitted top-level clause to preserve the grammar's item count. This gives 92 directly interpreted alternatives, 111 with evidence in an enclosing non-clause action, ten branches with structural evidence only and one excluded native alternative.

The bundle handler consumes the path, the aggregate name and the order_by= item as typed nodes. For a bundle that contains row-valued measures, the text of the order is parsed once, with or without quotes. Its tree is shared by the child queries, each of which resolves the references in its own scope. Row ordering applies to text sums, JSON and XML. A purely numeric aggregate such as count does not sort its input. The SQLite trace for direct and projected relationships requires two parses and four uses, with separate mutations for an extra parse and a missing retained order. The PostgreSQL and SQLite raw_collections tests rebind a preferred key. tests/bundle_order_parity.py adds 12 paired executions across PostgreSQL, SQLite and DuckDB using both model forms and two values for the NULL replacement. It checks ordered strings, arrays, empty owners and counts against explicit values, as well as bindings and column descriptions against Python.

The trace checks independently remove direct actions for 34 node kinds, including scalar calls, operands, measures and pivot dimensions, and change an entry reduction in isolated copies of the logs. The suite also removes an ORDER BY and a GROUP BY term in separate copies of the saved plans. Three additional mutations clear the column metadata, input names and bound parameters individually. Three more checks inject a parser reduction into a retained projection, remove its opening event or remove the entire event pair. The same three corruptions are checked independently for measure projections, selector ordering, conditions, ordered bundles and implicit paths. The corpus requires a retained order for each direct Choice in a compiled probe. The official workload also includes generated orders, so its reuse count is recorded separately. The suite also removes three pieces of unresolved-reference evidence and four pieces of independent collection evidence. Each damaged input must fail validation.

For the combined run, activate the sibling Python environment, set LOG and ASQUEEL_TEST_DSN as above, and run `tests/support/check_parol.sh sqlite duckdb mysql mssql`. MySQL requires ASQUEEL_MYSQL_PORT and ASQUEEL_MYSQL_PASSWORD for an isolated loopback instance with permission to create the randomly named fixture database. The script drops that database on exit. SQLite and DuckDB use in-memory connections. By default mssql only compiles plans. For a SQL Server Developer test on a hosted runner, set ASQUEEL_TEST_MSSQL=1 with pymssql installed and the amd64 2025-latest image already present. A failed initial login may be retried once with a fresh container. Fixture and query errors propagate immediately. The runner accepts the Developer EULA for this invocation, uses a disposable container with a random password and loopback port, waits for a successful version query, creates a fixture database and removes the container in a finally block. The same switch enables SQL Server execution in tests/raw_dialects.py. Remove optional engine arguments that are unavailable. The matrix lists each requested engine separately.

The compiler example emits the model as TYTX alongside the input options and Rust plan. The Python reference replays the model and compiles the original options with its own tree compiler. Neither compiler reads the other's SQL. For every pair of compiled plans the matrix compares result metadata (name, dtype, source, UI and encryption), ordered input names and typed bindings separately from database execution. A successful contract comparison alone does not count as a successful execution. Row selectors propagate the chosen field metadata through nested choices and projected relations. The child path remains local to its row source. The comparison keeps failed plans, backend-only errors, PostgreSQL-only macros and unsupported cases separate. Rows of unordered selects on the optional engines are compared as multisets. Output includes the individual case numbers and outcomes in parol.json. A comparison of the JSON-serialized bindings cannot distinguish a calendar date from an ISO date string. The official PostgreSQL harness also checks native Python binding types.

## Raw SQL on 0.12.0

The official PostgreSQL fixture uses the same snapshot for the Rust raw SQL,
the Python reference, direct SQL and oracle.sql. Check aliases strictly against
Python. The six differences with the hand-written references are listed below.
Use the matching Python bridge with date handling for nested parameter scopes.
The published bridge loses the date type in C08, C09 and C14.

The expression corpus has 159 probes and three datasets. Of 214 generated
alternatives, 214 have parser visits and mutation checks. The 213 reductions
with SQL evidence include 92 direct actions, 111 through an enclosing node
and 10 through a clause. The remaining native call is syntax-only.
See [expression evidence](parol-coverage.md) and [grammar coverage](raw-coverage.md).
An execution count requires a successful read on all three datasets.

| Engine | Successful Rust plans per dataset | Same-engine Python matches | Rust succeeded while Python failed |
|---|---:|---:|---:|
| PostgreSQL | 115 | 115 | 0 |
| SQLite | 98 | 98 | 0 |
| DuckDB | 100 | 100 | 0 |
| MySQL | 94 | 91 | 3 |
| SQL Server 2025 | 93 | 86 | 7 |

SQL Server 17.0.5075.4 supports concatenation in probe 90. Both compilers
retain the native syntax in 40 and 116, which this server rejects. These two
failures remain in the denominator of 95 positive plans. Negative probes 38
and 39 are separate. Tests also check the cursor types of all 279 successful
Rust results. The historical SQL Server 2022 figures below refer to an older
engine. The decimal scale differences in probes 30, 62 and 137 still apply.

The 0.12.0 hosted run used one raw library for the official API, bridge and
application checks. The unmodified application assertions yielded 2,141 passes,
85 failures on plan shape, 44 skips and six expected failures. A separate copy
omitted 41 specific shape or scan-count assertions in those 85 tests. All 85
passed the semantic replay. The MySQL integer maximum check was retained and
passed in the original run. The same run exercised 2,240 option reads per
engine, including 864 SQL Server cases with an invalid Python query checked
against PostgreSQL. Keep direct comparisons separate from reference errors
and the owner-scope discrepancies documented below.

## Earlier local validation boundaries

The per-alternative backend matrix records compiled probes, successful Rust execution, Python parity and direct actions with parity separately. Each stage requires a non-native semantic event for the reduction. Each execution must return rows or an empty result in all three distinct datasets. The trace tests duplicate a dataset and alter a row count on each additional engine, then omit the SQL Server results in an isolated copy. The latter must retain compilation evidence with zero executions or matches.

* The internal PostgreSQL fixture yielded 115 successful Rust plans on each of three datasets. All 345 executions matched the Python reference. Of 41 rejected cases, Python also rejected 39. Python emitted invalid SQL for probes 150 and 151. PostgreSQL rejected both with SQLSTATE 42601. Probes 38 and 39 contain invalid native SQL. Probe 72 conflicts with PostgreSQL's default MinWords value. The backend returned the same error codes for both compilers.
* SQLite, DuckDB and MySQL exclude 19 PostgreSQL-specific search probes. Matching plans across all three datasets numbered 98, 100 and 91 respectively. MySQL additionally executed 24, 79 and 83 on the Rust side. Python's explicit NULL ordering and reserved alias were rejected. Native SQL in 40 requires PostgreSQL-style cast syntax and 116 uses NOW(), which is unavailable in standard SQLite.
* When the local Python SQL fails and Rust returns rows, the combined run also checks those rows against successful Python executions on the other requested engines. It compares column names, bindings, values and multiplicities, requiring order for explicit sorting. Dates use ISO form across drivers. In the three MySQL cases above, both SQLite and DuckDB agreed on all three datasets (18 comparisons). The matrix keeps the three local execution differences. This check provides no evidence about Python cursor types on MySQL.
* SQL Server 2022 Developer 16.0.4335.5 executed 92 of 95 non-negative plans per dataset. Cases 38 and 39 were rejected separately as intended. Native PostgreSQL syntax in 40, the native concatenation operator in 90 and NOW() in 116 fail on this server with both compilers. All 85 locally comparable cases agreed on rows, names, cursor type codes, ordering where required and bindings. Python failed to execute seven additional cases. These involved NULLS placement (24, 83), one-argument CONCAT (27), a reserved alias (79) and nested aggregation (30, 62, 137). Rust uses CROSS APPLY to provide the scalar operands required by T-SQL. The SQL Server run also covers mixed nullable predicates and policy queries in raw_dialects.py. The lock check exercises a read with UPDLOCK and ROWLOCK without concurrent contention. The additional BIT test exercises a physical nullable flag in a projection, a negation, a CASE condition and an explicit filter.
* For 30, 62 and 137 an independent check accumulates the fixture amounts per invoice, then averages non-empty invoices per customer. All nine SQL Server executions returned the expected NULLs and DECIMAL values at scale six. Exact cross-engine comparisons remain different on the two nonempty datasets. For example, 626.666666 on SQL Server compares to 626.666667 on MySQL and 626.6666666666666 on DuckDB and SQLite. The reports preserve both values. No tolerance is used to classify these as exact matches.
* For the 20 internal official queries, bound PostgreSQL types, values, order, duplicates and cardinality matched Rust, Python, plain SQL and oracle.sql across 1,121,015 rows. Rust and Python also agree on names. Plain and oracle use different aliases from both compilers for C04, C05, C06, C09, C14 and C17. These six naming differences are informational. The official gate requires matching aliases between Rust and Python and matching data and types across all four paths. All 20 passed. The benchmark input and references remain unchanged.
* The earlier Python test bridge reported 11 aggregation and 100 composition failures on the same SQL shape assertions as before integration. The current Python reference and Rust now both report R for cosine distance in cases 43 and 50 with both source forms. PostgreSQL reports OID 701 (double precision). Set ASQUEEL_DISTANCE_REPORT to a JSON output path when running tests/search_parity.py to record the four comparisons. The test still compares all metadata and executed rows.

## Model validation and search evidence

Run `tests/virtual_parity.py` and `tests/search_parity.py` with the sibling Python package on PYTHONPATH, ASQUEEL_RAW_SQL=1 and ASQUEEL_TEST_DSN set to the disposable PostgreSQL instance. Without that DSN the PostgreSQL plans can compile but will not run. The virtual suite compares SQL, parameters, inputs, compiler metadata, column names, cursor type codes and ordered rows. SQLite cursor type codes are unavailable. For each of the authored and prepared models, PostgreSQL matched 78 result sets and 36 compilation errors, SQLite matched 64 and 50. Five invalid TYTX models yielded 14 matching Python diagnostics in both the Rust reference validator and the raw table constructor. These cover primary keys, composite members, CHECK and UNIQUE constraints, index columns and duplicate structural keys. The checks do not install extensions or create DDL from the model. Python method columns can be declared but explicit SQL references are rejected by both compilers.

Set ASQUEEL_SEARCH_REPORT to save the case numbers, model variants, row counts, column names and cursor type codes for each paired execution. The current suite has 80 PostgreSQL and eight SQLite comparisons. The PostgreSQL set includes the wildcard projection on the full-text catalog in case 72 for both source forms. This case number belongs to search_parity.py and is independent of the invalid headline settings in parol_cases.tsv. The distance report contains only the four pgvector comparisons. All four matched the coordinating session's report byte for byte.

### Query clauses, sets and CTEs

Run `ASQUEEL_TEST_MSSQL=1 ASQUEEL_CLAUSE_REPORT="$LOG/clauses.json" python3 tests/query_clause_parity.py duckdb mysql mssql` with the disposable settings below. PostgreSQL and SQLite always run. The test compares each raw Rust plan with Python on the same connection. It observes the arguments to the real Python adapter for composed reads so the named statement includes the compiler's WITH clause. Expected values are computed independently from the fixture rows. Cursor names and types, result metadata, input names and bindings must match. Decimal values are serialized as strings only when writing the report.

Each engine runs 92 ordinary reads and 16 count plans. The latter preserve the Python contract of returning keys for groups and result rows for DISTINCT. Only count results are compared without ordering. Another 80 reads per engine cross a derived source or one of four set operations with inner pagination, outer offset, grouping with HAVING and DISTINCT. The same parameter name has distinct values in separate scopes. A shared CTE is read twice by UNION ALL. Check for a single definition, duplicate preservation and independently bound outer values. PostgreSQL accepts a 63-byte name and rejects 64 bytes. Invalid names take precedence over unsupported hints on MySQL and SQL Server.

The five engines produced 968 matching result sets and 79 matching error messages. These are individual cases, including repetitions of the same rejection on different engines or page configurations. PostgreSQL ran 200 reads, SQLite and DuckDB each ran 194, MySQL and SQL Server each ran 190. Materialization hints are negative cases on the latter two engines.

### Model reads across packages

Run `ASQUEEL_TEST_MSSQL=1 ASQUEEL_MODEL_REPORT="$LOG/model.json" python3 tests/model_read_parity.py duckdb mysql mssql` with the disposable database settings below. PostgreSQL and SQLite always run. The report records metadata, bindings, cursor names and types, ordered rows and rejected queries.

For each engine, 24 profiles combine three prefix policies, explicit table names, schema overrides and physical column names. Each profile is crossed with all 16 enable/disable combinations of archive, broadcast, retention and enabled_when and compiled from both source forms. Wildcard, filtered alias and formula, and cross-package relation projections give 2,304 paired reads per engine. Distinct table markers, missing owners and duplicate rows exercise resolution, null preservation and cardinality independently of the Python comparison. Another 256 paired reads per engine cross explicit and implicit tables, columns and virtual_columns with colgroup defaults and renamed fields, using both source forms. The builder emits the same TYTX for all eight container combinations with the same grouping and naming policy. The test compares source hashes before compilation and requires four distinct additional inputs per source form. The grouped field inherits dtype T and overrides the default size. The alias exposes aux.person.name as its source. These include 64 executions of a named child query per engine. The formula combines #matching with #THIS.id and the child refers to #THIS.@owner.id. The row without an owner must survive the outer join and add zero to its own id. This yields 2,560 paired reads per engine. All 832 attempts per engine to address a physical name as a logical field were rejected. These repeat one diagnostic across the profiles. Only labels exposed in result metadata are checked semantically. Presentation-only attributes and write behavior remain outside these reads.

### Combined table options

Run `ASQUEEL_OPTION_REPORT="$LOG/options.json" python3 tests/option_parity.py duckdb mysql` with the same disposable PostgreSQL and MySQL settings as the Parol corpus. With no arguments this script uses PostgreSQL and SQLite. Set PYTHONPATH to include the sibling Python package. MySQL runs in an isolated random database on loopback. Append mssql with ASQUEEL_TEST_MSSQL=1 for the disposable SQL Server described above. PostgreSQL uses temporary tables. SQLite and DuckDB use in-memory databases.

The suite toggles sysFields, hierarchical, counter, df, fullUpd, cachedFetch and a package-local type with its package dependency in all 128 combinations for one set of field names and payloads. The cache option checks both the absence of the internal table when disabled and the generated SQL when enabled. Catalog probes are compilation checks. Separate grammar_matrix tests execute PostgreSQL and SQLite reads, including an existing cache table with an additional column on SQLite. Each model is compiled in authored and prepared form. Four reads exercise wildcard expansion, default ordering, explicit ordering with visibility filters disabled and logical deletion marking with a bound parameter. The checks include expected IDs, parent titles, child counts, hierarchy levels, fallback order keys, pointers and NULLs. A paired execution compares Python and Rust compiler metadata, bindings, inputs, cursor names and available types, and all ordered values. The report retains SQL text differences. For the original four engines the only allowed text difference is MySQL quoting of a simple AS identifier. SQL Server uses its own BIT predicate and generated expressions for hierarchy depth and record pointers. The report retains SQL differences for that backend separately. On each backend, 35 malformed system field dictionaries, six incompatible model configurations and 11 conflicting column declarations are checked separately before SQL emission. The validator and table constructor must both match Python's messages. These are model checks and do not count as database executions.


A second family varies relidx activation, field name, relation qualification, declaration order and the presence of archive, retention and broadcast. The 32 combinations exercise both source forms and the generated columns on detail and master_xtd. Each read checks the projection order and fixture values independently, including zeros and NULLs.

The third family enumerates the 256 subsets of id, ins, ldel, upd, user_ins, user_upd, draft and syscode. A title key replaces the generated id when id is disabled. A wildcard read checks column order and the visible rows. An explicit read checks the bound filter and the generated record pointer with draft and deletion filters disabled. Sixteen more configurations declare each system column before or after title with a different physical name, label and fixture value. The fixture checks the renamed primary key and independently changes the rows hidden by draft and logical deletion. The checks run on authored and prepared models.

Together the three families yield 2,240 reads per engine. All four original engines agreed locally on all reads. For SQL Server, 768 comparisons matched locally. Python generated unsupported IS NOT TRUE (544), concatenation with || (800) or length (128) for the other 1,472. Rust executed all 2,240. Ordered rows and names matched the PostgreSQL reference in every case, with compiler metadata and bindings checked separately against Python for SQL Server. Cursor types were compared only where both queries ran on the same engine. The report preserves missing local comparisons as null.

For the SQL Server options fixtures the driver preparation step was checked separately from direct execution of the Python compiler output. Of the 1,472 raw errors, prepareSqlText resolved the 544 boolean predicates, explicitly rejected 800 uses of || and left 128 unsupported length calls. The 544 additional successful executions matched Rust including SQL Server cursor metadata. This comparison never prepares Rust SQL with the Python adapter.

The SQL Server composition suite used a second disposable instance and the raw_plugin binding bridge. Run pytest with GNR_TEST_MSSQL_HOST, GNR_TEST_MSSQL_PORT, GNR_TEST_MSSQL_USER and GNR_TEST_MSSQL_PASSWORD from temporary_mssql(pytest_env=True) and select mssql in tests/test_composed_reads_backends.py. The bridge only formats named parameters for pymssql. The first run exposed 14 failures involving ordered count sources and three involving predicate use of derived bit columns. After correction, the normal suite passed 105 tests and failed 26 SQL shape checks. A separate diagnostic delayed those checks until teardown. All 131 bodies completed, including 127 using Rust, and all 26 teardown failures remained visible. These are additional to the 111 previously recorded SQL shape failures across the other suites.

### Cross-table and local option reads

Run these scripts with the disposable PostgreSQL, MySQL and SQL Server settings above. The attachment and numbering tests create catalog tables inside a PostgreSQL transaction and roll it back. They require a disposable database without existing attachment_file, counter or counter_block tables in the _asql_ schema.

```sh
ASQUEEL_LINK_REPORT="$LOG/linked.json" python3 tests/linked_hierarchy_parity.py duckdb mysql mssql
ASQUEEL_LOCAL_REPORT="$LOG/local.json" python3 tests/local_option_parity.py duckdb mysql mssql
ASQUEEL_ATTACHMENT_REPORT="$LOG/attachments.json" python3 tests/attachment_parity.py
ASQUEEL_NUMBER_REPORT="$LOG/numbering.json" python3 tests/numbering_parity.py duckdb mysql mssql
```

The four suites use tests/support/option_reads.py. For each original and prepared source they compare Rust and Python compiler metadata, parameter values and input names. Both SQL statements run on the same connection. The harness compares cursor names, cursor types and ordered rows and checks results against fixture expectations. Invalid models are passed to both Rust reference validation and table construction. Their diagnostics must agree with Python.

| Scope | Executed comparisons | Rejection checks |
|---|---:|---:|
| Linked hierarchy, both directions, key types, declaration order, root flags and counter | 480 per engine | 3 per engine |
| Local type labels, scoped counter, df columns with and without bagFields, fullUpd and disabled options | 192 per engine | 2 per engine for deferred release and sysrecords |
| Attachments with optional type, download, custom columns and scoped counter | 128 on PostgreSQL | 12 on PostgreSQL and 4 unsupported dialects |
| Numbering with format, period, code, dates, flags, starting value, method and parameters | 104 on PostgreSQL and 36 per other engine | 24 on PostgreSQL |

Only PostgreSQL generates numbering catalogs. The four other engines execute the application query and verify that neither counter table is exposed. The attachment collection count includes logically deleted links in the Python compiler. A direct read of the link table filters them by default. Both behaviors are checked independently, including a parent without links. These suites do not allocate numbers, store files, invoke handlers or test write-side behavior. The 3,736 comparisons and 65 negative checks are separate from the 11,200 combined option reads.

## Field and search integration

Run `tests/field_semantics.py duckdb mysql mssql` with the same temporary database settings as `tests/option_parity.py`. PostgreSQL and SQLite run first. Set `ASQUEEL_FIELD_REPORT` to a JSON file for the evidence. Eight combinations of descriptive attributes, custom declarations and composite uniqueness run against the original and prepared models. Each profile checks twelve projections. The fixtures include ties, an orphan, a missing owner, NULLs, Unicode, a non-projected ordering field and a projected name that conflicts with the default internal rank. The SQL for both compilers is executed for accepted cases. Metadata, bindings and inputs must agree before execution. Rust rows must match independent ordered expectations even when the Python reference fails.

| Engine | Rust reads | Matching reference results | Matching compile rejections |
|---|---:|---:|---:|
| PostgreSQL | 144 | 144 | 48 |
| SQLite | 112 | 112 | 80 |
| DuckDB | 128 | 112 | 64 |
| MySQL | 80 | 80 | 112 |
| SQL Server 2022 | 80 | 48 | 112 |

These counts describe the recorded run. SQL Server 2022 rejects the Python composite formula with error 102 at `||` on 32 local and related reads. Rust uses explicit text conversion and null-propagating addition. These cases have no comparable Python cursor types. On 16 DuckDB reads the Python legacy JSON list returned IDs 11 then 12 despite descending order. Rust preserves the order inside the aggregate. The test permits only that precise reference inversion or exact agreement. The two ordered aggregate projections also check that the internal rank stays out of JSON. Driver settings, package paths, extensions, constraints, labels, index and foreign-key attributes accompany reads. They do not configure the test connections or issue DDL from the model. pyColumn and interactive ask are rejection tests.

`ASQUEEL_RAW_SQL=1` with `tests/search_parity.py` and an isolated PostgreSQL with pgvector exercises two additional model variants. Set `ASQUEEL_SEARCH_VARIANTS` to an existing directory to preserve the reports. Each variant runs 80 paired reads with versioned profiles, explicit language and document settings on both source forms, including four distance checks with float8 OID 701. The two index methods are declarations only. No indexing, document preprocessing or provider calls are performed.

## Sort keys in DuckDB collections

Run `tests/collection_order_parity.py` with the disposable PostgreSQL DSN, SQLite and DuckDB. Set `ASQUEEL_COLLECTION_REPORT` to capture the ordered rows, cursor types and both diagnostics. The fixture checks two source forms, tied keys, NULL placement, an alias shadowing a physical field, quoted aliases, ordinals and a computed sort key outside the public projection. PostgreSQL and DuckDB also exercise per-owner LIMIT 2 on legacy JSON. SQLite supports only the aggregate form here.

In DuckDB an ordinal in a window order is a constant. An ambiguous bare name inside that window can refer to an input column even when ORDER BY on the SELECT refers to its alias. The raw path resolves positions against the public projection before adding internal fields. It orders the aggregate using output names when available and uses an internal rank for mixed keys. The internal rank stays out of JSON.

The recorded run returned all 90 ordered results as expected. PostgreSQL matched 36 reference results, SQLite 18, DuckDB 28 of 36. DuckDB's Python reference reversed two items on eight limited reads. Of 24 invalid positions, PostgreSQL and SQLite each rejected eight at execution and Rust rejected eight before sending them to DuckDB. DuckDB also rejected six Python plans. For the other two, its binder accepted position 3 after a computed first sort key despite the public two-column projection.

## Unresolved references

`tests/support/check_parol.sh` now runs `tests/support/reference_mutations.py`. Starting from successful PostgreSQL comparisons, rename one field, related field, edge, owner field, selector result or simple identifier. The Rust probe checks that the encoded terminal sequence stays identical. The driver requires the original ordered reduction sequence on the real compiler path, compares the Python rejection and passes any emitted SQL to PostgreSQL on all three fixtures. The matrix reconstructs ancestry from the postorder trace independently of the parser's saved subtree offsets. A rejected descendant is not a direct negative test of its parents.

The recorded 235 mutations cover 102 positive source cases. Both compilers rejected 234. Of these, 229 named the missing identifier with identical messages. Two text-search diagnostics match without naming the field. Three vector diagnostics differ by the Rust query error prefix. Authored paths and further steps after a selector now follow their respective reference diagnostics. The mutation test no longer permits a different relation message. One bare identifier in a PERIOD macro reached PostgreSQL, where both plans returned SQLSTATE 42703 on all three fixtures. These 235 probes are separate from the 214 terminal mutations. The latter test syntactic rejection only. See `references.json` and the numbered `reference_mutations` entries of `parol.json` in the test log.

## Observable collection behavior

Run `tests/collection_effects.py` with the fixture DSN for PostgreSQL, SQLite and DuckDB. Arguments select optional backends after PostgreSQL. Pass `sqlite duckdb mysql mssql` with the same temporary backend settings as the corpus to run all five, or `--postgres-only` for PostgreSQL alone. Set `ASQUEEL_EFFECTS_REPORT` to a JSON path for the execution evidence. The integrated run includes the same checks for each live backend. SQL Server uses a fresh disposable instance for this suite.

The fixture includes an empty parent, NULL-only children, a missing owner, duplicate amounts, ties, different time components and a second level of related rows. There are 37 raw queries per engine. The test compares names, types, inputs, bindings and rows against Python, then checks the result against fixture-derived expectations. Only the outer multiset is sorted for comparison. Each correlated selector must choose the specified row. The nine pivot probes check signed integers, a half-open interval, label order and all six timestamp parts at whole-second precision.

Five plans run again without recompiling SQL, each with a lower threshold, an upper threshold equal to the maximum and a NULL parameter. Thirteen pairs of projections check ten observable changes and three equivalences. These include the difference between COUNT(*) and COUNT(expression), DISTINCT in COUNT, SUM and AVG, direction and tie-breaking, explicit versus implicit LIMIT 1 and nested selectors. The matrix lists the direct actions separately from reductions appearing on only one side of a pair with different results. Such a difference alone does not establish which reduction caused the effect. SQL_TOKEN is excluded.


The five-engine run executed 185 original queries and 75 parameter changes. Each engine confirmed ten changes and three equivalences. The collection traces include direct actions on 50 alternatives. In 21 alternatives the reduction occurred on only one side of at least one pair with different results. Fourteen of those 21 still have only contextual evidence in the main corpus. These counts stay separate from the 159 main probes.

### Independent policies on correlated aggregates

Run `tests/nested_policy_parity.py` with ASQUEEL_TEST_DSN pointing to disposable PostgreSQL. SQLite runs in memory. Add `duckdb mysql mssql` to exercise the other engines with the isolation settings above. ASQUEEL_NESTED_REPORT saves rows, cursor types, parameter values and rejected options. In both flag arrays the positions mean exclude_draft, exclude_logical_deleted and ignore_partition.

For each authored and prepared model the test crosses 12 parent profiles (including mark) with eight child profiles. It checks all 12 distinct parent key and marker combinations and all eight distinct sums. It compares a correlated subQueryColumn using aggr, a MAX expression using camelCase policy names and a relation sum with default child policies. The first two use the same local parameter name with different thresholds. The tenant binding is required when either level filters by partition. Owners with no sales return NULL, and a NULL draft remains visible.

The run matched 192 reads per engine, 960 in total. SQL Server used Python driver preparation for 144 of its references. All Rust statements ran directly. Three conflicting option pairs and three invalid values were rejected with matching diagnostics on both model forms, 60 compilation errors across five engines. The child query now shares the parent diagnostics for invalid draft, partition and deletion flags. This covers the current tenant fixture. Allowed-tenant lists and write policies are outside this matrix.

### Tenant lists in nested reads

Run `tests/tenant_list_parity.py duckdb mysql mssql` with the disposable settings above. PostgreSQL and SQLite run by default. Set ASQUEEL_TENANT_REPORT to save the parameters, columns, rows and diagnostics. The four scope fields are the environment, parent ignore_partition, child ignore_partition and exclude_draft. The two ignore flags vary independently. Seven environments exercise singletons, repeated elements, absent matches, the empty list, an apostrophe in a value and current tenant precedence. A NULL tenant remains visible under an allowed list, but a current tenant requires equality.

On each of five engines, 112 reads matched the explicitly calculated rows and the Python driver results. The test compares plan metadata and bindings, then independently asks each compiler to prepare the command. DuckDB's Python adapter encodes internal parameter names in hex, so the comparison applies that naming convention only to the keys of a copy. Rust executes its own parameters unchanged. The PostgreSQL driver receives arrays, DuckDB uses unnest, and the other engines expand the list into bound elements. The test separately verifies six scalar-instead-of-list errors per engine after successful planning. These 30 preparation failures are excluded from the 560 executed comparisons.

The policy_lock fixture also executes the same compiled query after seven environment transitions on PostgreSQL and SQLite. A fixed outer id ignores the partition while its correlated count must follow changes to the child partition. Both a query created without a list and a query created with a list are checked against the expected counts and must reject a later scalar. The raw_dialects fixture tests the same child count in two independently compiled environments on DuckDB, MySQL and SQL Server.


### Multi-hop execution trace

Set ASQUEEL_RAW_SQL=1 and ASQUEEL_PATH_REPORT to an output file when running tests/multihop_parity.py on disposable PostgreSQL. The trace starts after the independent plan comparison and ends only after checking the rows returned by the Rust command. A forward customer link followed by its inverse invoices link must dispatch the recursive Path reduction exactly once. The test checks the bound separator, descending order, repeated owners, and an invoice without a customer returning an empty string and count zero. The suite matched 58 positive plans, 22 compiler errors and three model errors. This additional direct witness is separate from the 159-probe matrix.


### Typed selector results

The ChoiceResult node owns the full result span. Its four alternatives carry a field name, a related reference, another choice or a scalar call. The outer alias needs the criteria from later choices. The raw compiler stores these criteria in order and reuses them in the child query, including the parsed ordering inside a quoted option. The official workload records 16 direct selector actions and 16 result actions. Four repeated computations of nested criteria were removed.

Run `tests/selector_result_parity.py duckdb mysql mssql` with the disposable settings above. PostgreSQL and SQLite run by default. ASQUEEL_RESULT_REPORT saves the compiler metadata, parameter bindings, driver column types and ordered rows. On each engine the test compares three parameter values across two model forms. Every statement uses all four alternatives, including a parent without child rows. The five engines produced 30 matching results and 240 rows in total.

In raw_collections the same prepared query is rebound with two preferred keys on PostgreSQL and SQLite. A separate trace check requires exactly one parse of the nested quoted order, two selector result handlers and two retained order uses. The check rejects an extra order parse and a missing result action.


## Relation paths and absent owners

Reference dispatch distinguishes Field from Related. Path retains its recursive prefix and each Edge. Scalar, Choice and Exists keep their parsed path separately from their argument nodes. When a single-row relation becomes the child scope, the remaining suffix retains its byte spans without claiming a second original reduction. The retained_relation_paths test checks relocation across UTF-8 input.

Run `tests/relation_path_parity.py duckdb mysql mssql` with the disposable settings above. PostgreSQL and SQLite run by default. ASQUEEL_PATHS_REPORT saves the comparisons. The original and prepared models each exercise two bindings that return seven valid owners and one missing owner, and a third binding returning no rows. One missing owner uses a NULL key and the other a dangling key. The field, count and sum must be NULL, zero and NULL respectively. All 30 reads across the five engines matched Python and the independent expectations (160 rows).

## Search option witnesses

Run `tests/search_variants.py` with ASQUEEL_TEST_DSN pointing to disposable PostgreSQL with pgvector. ASQUEEL_SEARCH_VARIANTS records both model forms. The combined runner writes search.json and checks each reduction against the generated SearchOpt, ScoreOpt and RankArgsOpt variants. These 20 optional alternatives have contextual actions in the main corpus. The supplemental test verifies observable results without changing the direct-action counts.

For each model, 13 paired reads returned 50 rows. Three binding changes returned ten more rows. The English stemmer matches the plural where the simple configuration does not. Reversing the targets of two vector channels exchanges their cosine similarities. Reversing text queries exchanges ranks and highlighted words. Default, empty and explicit normalization 8 agree. Normalization 0 and doubled weights change scores by the expected factors. The tests also check three compiler rejections per model for duplicate or missing channels. Three deliberately damaged reports must fail validation even with matching original and prepared models.

## Group and order lists

Run `tests/list_variants.py duckdb mysql mssql` with the disposable settings above. PostgreSQL and SQLite run by default. ASQUEEL_LIST_VARIANTS writes the per-engine plans, cursor metadata, values and traced reductions. In the combined suite, lists.json joins the generated alternative table.

Grouping six rows by one, two or three keys produces two, four or five groups. Two distinct groups have identical projected rows with a NULL sum. Reversing the second and third ordering terms separately tests the tie breaks. PostgreSQL, SQLite and DuckDB also exercise explicit NULL placement in both directions. All five engines use both model forms. The 62 paired reads returned 260 rows. The trace requires the base reduction plus one recursive reduction per additional term, and the same option reductions for direction and NULL placement as the sort and term handlers consumed. The list reductions retain structural status in the main corpus. The separate result tests check what changing each list does.

## Measure options and pivot domains

Run `tests/bundle_variants.py sqlite duckdb mysql mssql` with the disposable settings above. PostgreSQL runs first. The default pair is PostgreSQL and SQLite. ASQUEEL_BUNDLE_VARIANTS saves plans, columns, diagnostics and the parsed and interpreted reductions for each accepted case. The combined runner writes bundles.json. The matrix lists only cases with full parity, including names. Its 31 alternatives are contextual actions under Bundle, kept separate from direct actions.

The fixture includes repeated quantities, an unowned item, a client with no items, NULLs, empty text and XML metacharacters. The checks cover scalar and multiple measures, ordering in both directions, join replacement, selected and default JSON and XML fields, typed XML NULLs, and signed, half-open and labelled pivot domains. MySQL and SQL Server reject join and JSON. XML is PostgreSQL-only. The ten semantic negatives per model and dialect check pivot names containing spaces, duplicate columns, multiple pivot declarations, invalid ranges, expanded width, invalid labels and noninteger EXTRACT values.

The five engines executed 174 Rust/Python pairs. Of these, 144 matched strictly. In 30 pairs Rust produces an unquoted result name for a quoted measure alias, as required by the existing raw_collections tests. Python passes the delimiters to the identifier quoting step and returns the delimiters as part of the name. The three examples are an outer alias, an inner numeric alias and a doubled quote. Rows and cursor types match. The reports retain both plans and cursor names for these cases under quoted_alias. They do not contribute to strict parity. Another 136 pairs were rejected by both compilers with matching diagnostics, including 100 invalid pivots and 36 unsupported format cases.

## Selector, projection and macro variants

Run `tests/choice_variants.py sqlite duckdb mysql mssql` and `tests/macro_variants.py sqlite duckdb mysql mssql` against the disposable fixtures. Both start with PostgreSQL. Their default second engine is SQLite. The integrated runner records choices.json and macros.json via ASQUEEL_CHOICE_VARIANTS and ASQUEEL_MACRO_VARIANTS.

The selector fixture crosses unquoted, single-quoted and double-quoted conditions and sort expressions with both directions for the second sort key. The two highest values tie and return different ids when this term changes. Independent expected results also distinguish the owner's threshold from the threshold on a related owner, implicit and explicit ordering, COUNT with and without NULLs and DISTINCT, grouping, precedence, argument order, alias delimiters and doubled quotes. Duplicate or empty options now identify the offending key in the Rust error. Across the two model forms and five engines there are 440 paired reads, 630 paired rebindings and 50 matching invalid cases. The projection aliases here belong to ordinary columns. The alias issue inside aggregate() is separate.

The macro fixture compares 100 paired reads and 320 rows. It checks apostrophes in the environment, primary and fallback keys, templates with a NULL field, a correlated named SELECT, date bounds and both forms of the period parameter. The complete plan parameters are checked before adapting placeholders. Date bounds use ISO calendar strings on the wire. The DuckDB driver only receives parameters referenced by the statement. The Bag cases check raw values, aliases and type metadata before application conversion. The separate macros.rs tests verify conversion on SQLite and PostgreSQL.

The combined matrix requires a supplemental execution record for each of the 121 alternatives without a direct handler, excluding SQL_TOKEN. The projection and selector suite also exercises the directly interpreted DISTINCT modifier. A supplemental record associates the reduction with a checked query and does not increase the count of direct handlers. The empty argument list in ROW_NUMBER() is structural evidence for native syntax. Its presence does not establish a separate Asqueel operation. Search and score wrappers require the same number of grammar reductions, clause events and direct search or score actions in each query. The test removes one of four score events from a two-channel query to verify this check.

## SQL Server option types and Unicode keys

Run `tests/option_parity.py duckdb mysql mssql` with the disposable fixtures. The 2,240 SQL Server reads agree with the PostgreSQL reference on names and ordered rows. Of those, 768 also match Python SQL directly on SQL Server 2022 and 544 more match after Python driver preparation. The other 928 retain a reference error (800 concatenations with || and 128 calls to length). They are excluded from local Python execution parity.

For these 928 reads, `support/option_types.py` checks the executed cursor against the SQL Server description of the Rust statement, cached by statement and parameter declaration. The 544 filtered reads declare @skip as varchar(80), matching the fixture column. The remaining 384 are parameterless. The checks cover 25 result layouts, ordinal positions, aliases, exact server types derived from fixture DDL and expressions, and driver type families. Five mutations exercise type loss, a numeric substitution for bit, a missing column, swapped names and a wrong cursor type. Server descriptions supplement the executed queries and do not count as additional executions.

Run `tests/record_pointer_parity.py postgres sqlite duckdb mysql mssql` to check six text keys on both source forms. With a SQL Server nvarchar key, converting the key to varchar(max) previously produced app.node.?? for 東京. The generated default now uses a Unicode literal and nvarchar(max). Each engine checks the exact key and pointer, including an apostrophe, combining marks, a supplementary character and trailing spaces. Four engines compare the Python cursor too. SQL Server compares Python plan metadata and bindings and checks the expected driver rejection.

## Explicit measure names and generated pivot names

Run `tests/measure_names.py duckdb mysql mssql` with the disposable fixtures. Inner AS and outer AS both reserve the explicit result name. A pivot instead generates one name per bucket even when the measure supplies an explicit base. Reserve explicit names before allocating suffixes, shorten generated names exceeding 63 UTF-8 bytes in full-name order and reject a generated name colliding with an explicit one. The tests check the physical cursor names and returned rows as well as plan metadata. They include reverse bucket order and a multibyte character crossing byte 60.

The five engines executed 80 paired reads on original and prepared models and rejected 50 duplicate names. Of the 80 reads, 78 match strictly. With an nvarchar dimension and the two labels 東京 and 大阪, both compilers originally returned zero counts on SQL Server despite the stored values. Rust now uses Unicode literals and returns one match for each label on the expected owners. Two Python results remain incorrect. Both are recorded independently of the 30 quoted alias differences.

A diagnostic run in an isolated copy of the Python source decoded quoted measure names at both AS positions and used Unicode literals for SQL Server pivot labels. All 174 measure pairs and 80 name pairs then agreed, with unchanged negative cases. These counts do not replace the results from the unmodified reference checkout.

### Unicode comparison keys

The Python 3.12 reference uses str.casefold() for reserved projection names, pivot labels, suffix allocation and CTE shadow checks. The Rust build embeds src/casefold.txt using Unicode 15.0. Each line contains a non-ASCII scalar followed by its full folded spelling. ASCII is handled directly. No Unicode normalization is applied. Run `python3.12 tests/support/fold_table.py` to compare all mappings with Python. Use `--write` for intentional regeneration. An upgrade of the reference Unicode version requires updating this export and its version check together.

The name fixture tests sharp s, final sigma, a ligature and a conflict between a pivot label and an explicit inner alias. A positive case uses distinct names whose first 60 bytes compare equal after folding. It checks both suffixes against the executed cursor while preserving the original spelling.

## Default schemas and physical names

Run `tests/schema_defaults.py duckdb mysql mssql` using disposable fixtures only. The MySQL test creates a fresh database called public and drops it only after successful creation. Each test uses two homonymous physical tables containing different values, including a NULL. It checks a cross-package join, package-level schema and table-level override on both original and prepared models.

Without an explicit schema the Python model chooses main for SQLite and public otherwise. Rust now resolves public for DuckDB and MySQL too. The schema must already exist when running application queries. SQL Server 2022 reserves public for a database role. On the isolated server SCHEMA_ID was NULL, DATABASE_PRINCIPAL_ID was 0 and CREATE SCHEMA failed with error 2714. Rust keeps dbo for this backend. Of 30 Rust reads, 28 agree directly with Python. The two implicit SQL Server references fail with error 208. The test preserves those failures and additionally executes a separately compiled Python model with explicit dbo to compare cursor names, types, bindings and rows.

## Composition requests through RawCompiler

The wire format lists the operands before the step that consumes them. Ordinary operands are consumed once. A named CTE may be referenced by several later steps, but every step except the final one must have a later reference. This rejects disconnected subqueries, including entire unused chains of CTEs. The final step may itself be a CTE.

Run `cargo test --locked --test raw_steps` to check named plans and native queries for select and count. The SQLite fixture checks shared use through a second CTE with UNION ALL, including duplicate rows, order and counts. With ASQUEEL_RAW_LIBRARY set to the built library, run `python tests/support/raw_step_bridge.py` from the crate root with the Asqueel Python source on PYTHONPATH. It runs the Python reference first, disables the Python compiler context during the native run and checks six native calls with three different parameter values, including an empty result.

### Page and count execution through the native library

With ASQUEEL_RAW_LIBRARY set to the current native library and the usual disposable test connections, run `python tests/support/page_bridge.py postgres sqlite duckdb mysql mssql`. Each database runs 48 combinations of source (derived or repeated CTE with UNION ALL), inner pagination and final pagination. Each combination executes fetch and count twice, changing a parameter that appears only in ORDER BY. The test requires exactly two successful native compilation calls per combination, one for each statement, and disables the Python compiler context on the native path.

A zero limit preserves all remaining rows under the Asqueel contract. A positive offset still skips rows. The independent expectations apply the inner descending sort and page before duplication, then put the selected id first and apply the final page. The five engines agreed with Python and the expected data on 480 fetches and 480 counts, including duplicates and empty pages.

## Named values and projection sequences

The raw JSON compiler accepts application parameter names alongside query options, including the options of individual table and derived steps. Names are owned by the query scope and validated by the same code as native keyword arguments. They are never interned into static Rust strings. A binding supplied both directly and in sqlparams is rejected. Reserved names are rejected even when a placeholder with the same name is present. For raw SQL, unused keyword arguments produce UnusedQueryParameterWarning records in the plan and prepared query. The standard Rust compiler keeps its strict diagnostic. A direct keyword whose only use is in an omitted order is unused. That order is still checked for invalid expressions. Explicit sqlparams mappings do not produce warnings.

The JSON response exposes a warnings array when needed. Each element contains name and input_parameters for the original SELECT scope, without values. The Display implementation renders the Python warning text. The SQL of a composed query contains only the necessary scoped bindings. Shared CTE definitions issue warnings once. Fusion reports the two candidate scopes independently.

Run `python tests/support/keyword_warnings.py postgres sqlite duckdb mysql mssql` with the same settings as binding_bridge.py. ASQUEEL_KEYWORD_REPORT selects the JSON log. This test passes direct keywords to the Rust library, records its raw responses and executes the resulting statements with the Python adapters. It compares warnings, column names, cursor types where available, model metadata, values and bindings to the Python application. In the existing Python wrapper, keyword arguments merged into sqlparams before crossing the bridge can no longer be distinguished by Rust. In particular, the test makes no claim that the Python wrapper re-emits the native warnings for composed queries.

The raw application API accepts rowidx as a binding, including in search
conditions, derived queries and shared CTEs. The lower-level plan_query
and plan_count calls keep the Python compiler rejection of the rowidx
option. Both accept a mapping entry named rowidx. The cached snapshot
test in raw_steps.rs shows a user value of 1 in the predicate alongside
generated positions 0 and 1. Its ignored PostgreSQL test requires a
disposable ASQUEEL_TEST_DSN. Run
`cargo test --locked --test raw_steps -- --include-ignored` there.

The keyword test covers twelve reads and twelve counts per engine,
including rowidx as a direct value, unused argument, mapping entry,
NULL and two different values across shared CTE scopes. Five engines
agree on 170 selected rows and 140 warnings. All 140 negative probes
are rejected. One hundred messages agree exactly and forty have the
Rust query prefix. In search_bridge.py, ASQUEEL_ROWIDX_SEARCH_REPORT
records 24 paired PostgreSQL reads and 24 Rust counts compared to the
lengths of the Python results, on both authored and prepared models.
Text, nearest-neighbor, fusion and reranking each cover an active row,
a logically deleted row and a NULL parameter.

A nonempty sequence of projection strings is joined once before parsing the columns clause, including commas inside a string literal or a nested function. The compiler rejects empty or non-string elements. The projection parser and parameter discovery are shared with the single-string form.

Run `cargo test --locked --test raw_steps` and, with the disposable fixtures and native library, `python tests/support/binding_bridge.py postgres sqlite duckdb mysql mssql`. Each engine checks three pairs of distinct lower and upper bounds, including an empty result, using both projection forms. The application and direct JSON paths each execute six reads and six counts per engine. The test checks the four scoped parameter names and values, output names, driver types, model metadata, order and rows. The Python compiler is disabled during native execution.

### Measures on model subquery columns

A model subquery column supplies its own label for a computed measure.
A projected aggregate bundle still needs an alias for a computed value.
Only bundles can expand a pivot. Reject a pivot before expansion for a
subquery column, even with one bucket, because extracting the measure
alone would lose the bucket predicate. Imported non-null `aggr` and
`mode` attributes must be strings. The `aggr` attribute does not enable
the removed relation method `.aggr()`.

In a numeric measure, `DISTINCT` is SQL inside the value expression.
It contributes no visit to the Asqueel scalar operand DISTINCT alternative.
Run `python tests/subquery_measures.py duckdb mysql mssql` with the same
fixtures as option_parity.py. PostgreSQL and SQLite run by default.
Original and prepared models give 60 paired reads (180 rows) and 80
paired rejections across the five engines. The reads check computed
sums, duplicates, NULL and empty groups, a dependent formula, a filtered
single bucket and quoted text. Rejections include both pivot sizes,
multiple measures, missing projection aliases and obsolete method calls.

For numeric measures each value has its own optional SQL modifier. A
single projection compares SUM(ALL ...), SUM(DISTINCT ...), multiplication
and scalar COUNT(DISTINCT ...) with independent expected rows on all five
engines. The AST check inspects only the leading tokens of each value.
It leaves nested expressions intact and rejects a wildcard or a repeated
modifier even after the first comma. The twelve invalid expressions in
virtual_parity.rs are Rust planning checks without database execution.

The companion check in tests/support/measure_rejections.py uses explicit
scalar aliases to avoid a premature naming failure in Python. Both model
forms gave 24 Rust planning rejections. Python rejected the two missing
operands during field lookup. The other 22 Python statements reached
PostgreSQL and failed with syntax errors (20) or undefined SUM(*) (2).
Each failure runs in its own savepoint. No rejected Rust statement is
counted as an executed query.

### Quoted result identifiers

Raw field discovery and substitution preserve double-quoted SQL identifiers
and backtick identifiers. They still process single-quoted legacy template
strings. The lexer provides the same protected ranges in both passes.
An alias containing a dollar sign, a relation name or comment punctuation
does not create an extra field or change the output label.

Run `python tests/identifier_parity.py duckdb mysql mssql` for all five
engines including PostgreSQL and SQLite. Original and prepared models
give 70 Rust reads. Check each label in the plan and the cursor and each
ordered row independently. The Python reference matches 20 reads, rejects
20 during field lookup and emits 30 invalid statements by substituting a
field inside a quoted name. These are separate from the quoted measure
alias differences in bundle_variants.py and the two Unicode pivot value
differences in measure_names.py.

### Field-valued WHERE parameters

Raw WHERE embedding uses the dialect parameter scanner before resolving
a model field. It ignores quoted identifiers, comments, escaped colons,
PostgreSQL dollar quotes and double-colon casts. Single-quoted strings
retain legacy template substitution. Input order is significant when a
relation expression introduces another parameter. Only a token that was
replaced consumes its input. Repeated occurrences share one lowering.

Run `python tests/field_parameter_parity.py duckdb mysql mssql` to include
all five engines. The fixture has distinct physical columns named
`":other"` and `"$id"` with opposite flags. With original and prepared
models, all 84 Rust reads returned the expected ordered ids. These include
30 reads on derived tables with scoped names and comments. The Python
checkout matched on 70 reads and generated 14 invalid SQL statements,
ten for quoted identifiers and four for casts on PostgreSQL and DuckDB.
The comparisons check plan inputs, parameters and metadata before execution.
The Rust unit test separately checks that opaque text alone cannot consume
an input or trigger lowering.

### Virtual relation variables

A used `var_*` value is an expression in the owner scope. Lower its Parol
tree once and resolve scalar calls and fields there. Use the existing
binding allocator to carry a private slot through the child predicate.
Only the child binding pass inserts the resulting owner SQL, so that SQL
is never parsed as child Asqueel. Quoted and commented occurrences alone
do not activate a variable. Re-entering the same variable through a
collection raises a cycle diagnostic. An outer collection keeps its own
dependency slot when a variable introduces a second collection.

Run `python tests/virtual_inputs.py duckdb mysql mssql` with PostgreSQL
and SQLite included by default. Over original and prepared models, 60
Rust reads matched the fixture rows and cursor labels. Ten match Python
on the same expression. Python rejects the other 50 original inputs.
Forty separate controls move the same source expression to a formula
column, and ten omit an unused variable mentioned only in quoted text
and a comment. All controls agree on names, types, inputs, parameters
and values. They are separate evidence and do not count as direct parity.
Twenty negative plans fail in both implementations. The additional
raw_collections.rs tests check a direct cycle and the per-owner limit
dependency. The trace asserts one virtual_input event per used value,
including a variable referenced twice, and none for the unused value.

### Projected relations across a join

For a sale reading its peers through @owner.@sales, the join uses the
customer key. A variable in the projected condition still reads the
declaring sale. A second relation on the customer can bind the same
variable name independently. The derived context retains the active
expression stack before and after a per-owner limit.

An inherited source can contain both a physical join and a user
predicate with the same #THIS.id token. The join uses the intermediate
customer, while the declared predicate uses the sale. Byte ranges on
the assembled predicate record each distinct scope. The resolver binds
Owner nodes at these positions on the single Parol tree, including
retained consumer conditions. Composing a predicate shifts the ranges.
A slice consumes its own ranges before the outer filter is added.

Run `python tests/virtual_owner_scope.py duckdb mysql mssql` to include
all five engines with original and prepared models. The 100 Rust reads
match 500 expected rows, including a NULL amount and an orphan. In each
read the external var_current stays bound to 9, even when two inner
relations have the same variable name. Ten match Python directly.
Python returns different rows in 80 reads (20 variable cases and 60
#THIS cases). It resolves amount on the customer and rejects another
ten cases. The test checks these discrepancies and
accepts agreement if Python changes. Twenty missing-field cases fail
in both compilers. Python names the intermediate table.
Ninety separate Python controls use a single-level variable condition
without projection. They agree on rows, cursor types, result metadata,
labels, inputs and values. Both compilers reject count() on the ten
limit-one cases. A separate SQLite test reads the chosen peer's id,
including a missing peer, through the same projected relation.
These controls do not count as direct matches. Set
ASQUEEL_OWNER_REPORT to capture SQL, rows, cursor descriptions, input
slots and diagnostics.

### Ordering on a numeric bundle

The order_by= item is an order_by clause even when a bundle contains
only count and numeric measures. Parse it once, share the tree, and
validate the Asqueel terms once in the collection scope. A projected
relation exposes its projected names only. This check uses an isolated
resolver, so a join required to resolve the sort key cannot multiply
the input rows. The order of rows does not determine the result of
these scalar measures. Their SQL has no extra ORDER BY on the single
aggregate row. Mixed bundles still order their row collections.

Run `python tests/scalar_order.py duckdb mysql mssql`. Fifty paired
reads on five engines (including ten unordered controls) verify counts,
sums, NULLs, labels, types, inputs and bindings. The 40 ordered plans
each have one parse and one lowering for two measures. Rust rejects
60 invalid declarations which Python accepts without using their
ordering. These are planning checks, not failed database executions.
The tests in raw_collections.rs also cover projected relations. Native
SQL syntax outside the Asqueel constructs remains dialect-defined.

### Calls after a named row selection

A named optional row can start a path ending in a selector or scalar
measure. For example, @latest.@client_id.@items.@min($id).id picks a
client's latest item and follows its client link before selecting the
lowest item id. The compiler splits the retained path at the named
edge. It moves the remaining call, its operand and any result nodes to
child-relative byte positions. The outer alias still describes the full
path. An absent first row yields NULL even when the final call is count().
An exists() call cannot be a choice result under expressions.ebnf.

A named row declared with limit=1 or one_one=True takes a field,
optionally with inline @(...). A new filter restricts the candidates
before the row is selected. An explicit order replaces the declaration
order for this selection. The model condition remains in force. A limit
above one still bounds the collection before a consumer selects a row.
Applying count, numeric measures, exists, aggregate, @min or @max
directly to an already selected row fails before SQL generation.

Run `python tests/named_choice_parity.py duckdb mysql mssql` to cover
the five engines and both model forms. The 270 reads and ten rebindings
agree with Python on cursor descriptions and ordered rows. Initial plans
also agree on result metadata, input names and parameter values. There
are 70 chained reads and 200 direct field reads crossing default,
explicit, ordered, filtered and combined selections with limit=1,
one_one, a to-one prefix and a projected source. All 320 invalid cases
agree on the diagnostic. Each implicit trace must show a single handoff
and no parser reductions inside the reuse interval. Scalar and selector
reductions must match the number of authored calls. The raw_collections
tests also cover grouped source ordering, six invalid clause contexts
per dialect and a projected source across an intermediate owner.
Set ASQUEEL_NAMED_CHOICE_REPORT for per-case SQL and results.

### Projected keys and grouped aliases

A query-backed relation uses the physical origin of each expanded
column for its primary key tie breakers. A wildcard can expose a key,
and an alias changes its visible name. An expression named id or an id
from a joined table cannot identify the original row. A projected
foreign key is navigable by its exposed name. A selected projection
cannot lead directly to another selector or scalar aggregate.

For a grouped relation, Parol provides both the group expressions and
the alias boundaries in the column list. The compiler records each key's
output position and lowers the same group tree to SQL. The trace checks
one reduction per group clause and two column clauses per successful
read, one for the parent and one for the relation.

Run `python tests/projected_key_parity.py duckdb mysql mssql` with
ASQUEEL_PROJECTED_KEY_REPORT set to capture the evidence. Across the
five engines and two model forms, 120 reads agree on the 360 expected
rows, column names, Asqueel metadata, inputs and parameter values.
Both compilers return the same diagnostics for 100 invalid cases.
Cursor types now agree for all 120 reads. MySQL formerly returned the
physical INT (code 3) in the raw scalar subquery and BIGINT (code 8)
in the Python MAX(CASE...) result. Four controls reuse the same plans
after changing only the temporary entries.id to BIGINT. Two additional
reads return both signed 64-bit endpoints and a NULL.

### Choosing a member of an ordered collection

When no new sort is supplied, a projected collection with a per-owner
limit retains the entire order including generated tie breakers. For
two equal quantities ordered descending, the larger id wins. Explicitly
ordering the projected rows by quantity uses ascending projected keys
for ties. The SQLite regression tests both on the same pair of rows.

For a direct integer field (I or L) picked from a bounded or projected
collection, MySQL's reference result is a signed 64-bit integer.
Rust emits CAST AS SIGNED around that scalar subquery. Ordinary physical
relations, singleton projections, text fields and subsequent foreign
key lookups keep their native cursor types.

Run `python tests/member_parity.py duckdb mysql mssql` with
ASQUEEL_MEMBER_REPORT for the plans, metadata and results. The 350
reads cover five sources, seven selectors or result fields, both
model forms and five engines. All 1,050 rows and cursor descriptions
agree with Python. Each case checks independent row expectations,
ordered input names, bindings, metadata and a single Parol choice.

For an unbounded projected collection, the declared order keeps its
original clause AST and source offsets. The SQLite regression
`projected_collection_keeps_declared_order` checks the resulting
concatenation, including ties and the empty collection. The Parol
integration script checks two order visits (owner and collection)
and one reuse of the collection order in `projected-order.trace`.


### Native result types on SQL Server

The SQL Server corpus run writes `mssql-parol/native-types.json`.
For every successful SELECT, `parol_mssql_types.py` asks SQL Server to
describe the batch with the same pymssql parameter substitution. It
compares ordinal, name, native type including width or scale, and
inferred nullability. This supplements the FreeTDS type category and
the NULL values checked in the actual result rows. Across three
configurations there are 255 paired descriptions. For the other 21
Rust executions, independent checks use the fixture DDL and SQL
Server's result types for CONCAT, SUM and AVG. These remain Python
execution failures.

Standalone EXISTS and NOT EXISTS always return a truth value. Their
projected CASE has an explicit ELSE 0, including under parentheses.
A compound predicate may evaluate to UNKNOWN. The live
`nullable_flags` fixture checks both AND and OR with UNKNOWN and
verifies the actual NULLs alongside the two-valued projections.

### Observable effects of structural dispatch

The ten non-native alternatives with only clause-level evidence in the
original corpus have an additional test in `tests/support/parol_effects.py`.
The four grouping and sorting list reductions are exercised by changing
one key or its direction. Six Atom wrappers exercise owner references,
templates, environment lookup, named subqueries, range filtering and
full-text search. Every pair has an independently predicted result.
For the named subquery the control reads the local amount instead.
The other pairs keep the same wrapper on both sides.

The test executes 20 Rust plans and their Python counterparts on
temporary PostgreSQL tables. It checks ordered results for sorting,
multisets otherwise, cursor names and OIDs, and the compiler metadata,
inputs and parameters. Each pair must produce a visible difference.
A further ten invalid references retain a complete matching sequence of
parser reductions from the positive probe. Both compilers reject them.
The TSQUERY diagnostic identifies the macro without naming the missing
field. The ENV diagnostic differs only by Rust's query prefix.

The nine portable pairs run on SQLite, DuckDB, MySQL and SQL Server.
TSQUERY is PostgreSQL-only. Across the five engines, 92 paired reads
return 339 rows per implementation, with 46 same-tree rejections.
These are additional measurements of the same ten alternatives.
They do not change the direct action count. Each run uses four customer
rows and four invoices, independently of the three main corpus fixtures.
SQLite has no cursor type codes. SQL Server uses the native result type
and nullability from sys.dm_exec_describe_first_result_set for both
statements, checked separately against the declared fixture.

For SQL Server the paired templates use a literal prefix and one field.
The two original single-placeholder queries run separately on the same
database. Rust returns the expected eight values with type varchar(9)
and non-nullable metadata. The Python SQL fails twice with error 189
because CONCAT needs at least two arguments. This is separate from the
92 matching reads. Logs in effects-mssql/single-placeholder.json retain
the SQL and errors.

Run tests/support/check_parol.sh with the engines listed above to
regenerate the matrix. The PostgreSQL structural-effects.json and
structural-negative.json files are at the report root. Other engines
use effects-ENGINE subdirectories. The validator rejects altered rows,
metadata, missing dispatch, edited trees and changed diagnostics. It
also rejects changed lower bounds and missing SQL bindings on all four
portable backends, plus a shared incorrect native width and a changed
single-placeholder result on SQL Server. A compile-only run cannot
supply any of these execution witnesses.

### Ordering distinct rows and collections

Run `python tests/distinct_collections.py` against the disposable PostgreSQL
fixture, SQLite and DuckDB. Set ASQUEEL_DISTINCT_REPORT to save the SQL
and both ordered results. In DuckDB, when a collection needs a hidden rank,
the generated DISTINCT ON key contains only the requested output positions.
This keeps different ranks from turning duplicate rows into distinct values.
The child query still orders and pages before JSON or string aggregation.
This SQL detail adds no DISTINCT ON option to the public API.

The 288 reads cover the original and prepared models, ascending and descending
order, duplicate values and NULLs, a missing owner, legacy JSON, to_json,
join and child pagination. All 144 DISTINCT reads matched Python, including
48 using a hidden sort key on DuckDB. These 48 exercise a DuckDB extension
accepted by both compilers. The portable contract in queries.md requires
projected sort keys. A hidden sort has no portable choice of representative
if equal projected values are interleaved. The fixture keeps equal values
adjacent. Of the 144 reads without DISTINCT, eight DuckDB reference reads
returned the correct multiset in the wrong order after LIMIT. The test
keeps both orders and checks the Rust result against independent expectations.

Run `python tests/distinct_order.py duckdb mysql mssql` using the same
isolated backend settings as the Parol suite. ASQUEEL_DISTINCT_ORDER
selects the result file. SQL Server and MySQL use CASE to implement NULL
placement. An ordinal or alias must resolve to its projected expression
inside the CASE. SQL Server requires the sort on a DISTINCT result to be
outside the deduplication step. The outer SELECT retains the original
output names and applies TOP or OFFSET/FETCH after sorting.

Each engine executed 42 ordered reads with direct fields, aliases, a bound
expression, multiple sort keys, positions, duplicate NULLs and pages. The
126 PostgreSQL, SQLite and DuckDB comparisons matched the reference. For
the other 84 the Python plans contained unsupported NULLS FIRST/LAST syntax.
The checks retain SQL Server error 102 and MySQL error 1064, compare model
metadata and bindings, and verify Rust results and cursor types directly.
A further negative probe orders a DISTINCT result by a hidden physical
field on PostgreSQL and SQL Server. Rust rejects this before execution.
The Python SQL fails with 42P10 and 145 respectively.

### Native dollar-quoted SQL text

PostgreSQL and DuckDB accept SQL literals delimited by a pair of dollar
signs or matching tags. The lexical scanner retains the original UTF-8
span through the exact closing tag, even with embedded quotes, commas,
comments, macro names and unmatched parentheses. Clause splitting,
reference discovery, template substitution, dependency reporting and
result type inference skip the same body. This leaves single-quoted
legacy templates and double-quoted output names unchanged. The native
literal alone never provides semantic evidence for an Asqueel operation.

Run `python tests/dollar_literals.py postgres duckdb mssql` with ASQUEEL_TEST_DSN pointing to
a disposable PostgreSQL fixture, ASQUEEL_TEST_MSSQL=1 for the temporary
SQL Server container and ASQUEEL_DOLLAR_REPORT set to the desired JSON
report. Across original and prepared models, the 56 dollar-quoting and control reads
matched independent row, name, cursor type and binding expectations.
The four ordinary controls matched Python directly. The Python legacy
splitter does not implement dollar quoting and its reference compiler
rejected the other 52 probes. These are native SQL extension checks,
separate from grammar parity. No support on other engines is inferred.

The Rust PostgreSQL driver test in `raw_collections.rs` rebinds the owner
for three different collections. The separator contains a literal
parameter marker. The query also projects a dollar-quoted value under
the quoted alias `a$$b`. Six negative field lookups across the two
dialects prove that resolution resumes after the exact closing delimiter.
Four additional malformed delimiter probes fail at compilation.


### Escaped strings and nested SQL comments

In PostgreSQL and DuckDB the prefix E at a token boundary introduces
a string with backslash escapes. Keep this token whole when locating
commas, aliases, macros and predicate operators. As with ordinary
single quotes, field templates still expand inside the text. A scalar
binding marker inside the quoted text remains literal. The PostgreSQL
driver rebinds three owner ids next to the same marker in a string.

For PostgreSQL, DuckDB and SQL Server, the parameter scanner records
inner comment delimiters. Before clause splitting and formula lowering,
each inner delimiter becomes two spaces. This preserves byte positions,
line breaks, quoted text and the outer comment. On SQLite and MySQL
the first closing delimiter still ends the comment. The Rust tests
check missing fields after a comment and reject unclosed nested blocks.

The extended fixture executes 52 reads each on PostgreSQL and DuckDB,
and 14 on SQL Server, including grouping, HAVING, descending order and
formula expansion on both source forms. All 118 check values, cursor
types, labels and bindings independently. Python also executes 24 with
matching results. Its parser or resolver rejects the other 94. Native
syntax does not count towards semantic coverage of the EBNF.

### Native search constructors and composition

The structured query API accepts a search operand with the method
`tsQuery`, `vectorQuery` or `hybridQuery`. See `bindings/README.md` for
a JSON request. The operand invokes the same Rust constructors as the
typed table API. The generated predicates, user conditions, projections
and sort expressions follow the raw Parol path. In fusion the condition
is compiled once per candidate read. Each candidate owns its bindings.
A later derived query can use the same name with an independent value.

With the native library built, set ASQUEEL_RAW_LIBRARY and point
ASQUEEL_TEST_DSN at a disposable PostgreSQL instance with pgvector.
From the Rust checkout run
`PYTHONPATH=tests:../asqueel/src python tests/support/search_bridge.py`.
Set ASQUEEL_SEARCH_BRIDGE_REPORT for the JSON report. Run the standalone
test with assertions enabled, as it captures the native process's trace
descriptor during each FFI call.

For each profile the two model forms yield 28 direct successes and 36 matching diagnostics.
The named plans agree with the typed Rust API and Python on SQL, parameters,
input names and metadata. The test executes both plans and compares
ordered cursor rows and types. It reruns six successes with keyword
bindings and executes another six fetches and six counts over shared
CTEs and UNION ALL. Expected rows for these compositions come from the
independently executed inner results, filtered and duplicated in the test.
Across the default, HNSW and IVFFlat model profiles, 138 native reads return 402 rows, including count rows. Another 108 calls are rejected. The profiles are declarations. The tests use vector columns on temporary tables without installing physical indexes.
Each successful call requires a Parol field action. The trace requires
a text search action only for lexical or hybrid searches. A vector
distance is native SQL and does not count as a text search action.

The Rust test `raw_search_arguments` checks twelve invalid requests
through both the named and driver APIs. The ignored `postgres_search`
test in `tests/search_options.rs` exercises the driver on a temporary
table and rebinds a shared hybrid CTE three times. Counts of 8, 4 and 0
agree with the rows, including the duplicate ids introduced by UNION ALL.

### Orders on unpaged operands and base counts

A derived input, a set operand or a CTE without a positive limit or
offset contributes its entire row set. The Python compiler replaces
the input ordering with an empty string. The raw Rust path now checks
the explicit order before omitting it from SQL. A base count also omits
the sort. A count over a composed result retains its outer ordering and
parameter contract. A positive limit or offset on an operand keeps its
sort in the SQL that selects the page.

The check uses an isolated resolver with the current source, search
channels and inherited relation scope. It validates derived aliases and
Asqueel references without adding joins, dependencies or bindings to
the executed query. An input used only in the omitted order does not
become a runtime parameter. SQL-only expressions remain subject to the
database's syntax rules when emitted. The isolated resolver does not
claim to validate arbitrary native SQL.

Run `cargo test --locked --test raw_steps` for direct, derived, set and CTE
requests. The shared CTE test checks that a related sort adds no join.
Its Parol trace contains one order visit, one direct order action and
one direct related reference, although the CTE is read twice.

With ASQUEEL_RAW_LIBRARY set to the current native build and the same
isolated databases as the page tests, run
`python tests/support/operand_order.py postgres sqlite duckdb mysql mssql`.
ASQUEEL_OPERAND_ORDER_REPORT records rows, counts, cursor metadata, input
names, scoped values and diagnostics. On five engines, 160 paired reads
and counts matched, including 720 selected rows. Unbounded parts discard
the inner preferred id while paged parts retain independent values.
In 80 negative cases the Python reference returned rows or counts even
though the order named a missing field, a missing relation, a trailing
comma or the removed aggr() operation. Rust rejects all 80 before execution.
The original reference behavior remains visible separately in the report.

### Prepared operators and live values

The native prepared path in raw_collections.rs tests REGEXP and ILIKE
with literal SQL, quoted aliases, parameters, PostgreSQL dollar and escape
strings and REGEXP_REPLACE. SQLite keeps complex predicates intact and
applies the legacy 0/1 expansion to standalone references. SqliteSession::open
registers regexp for the legacy ~* operator, using case-sensitive matching
at the start of the string by default, as in the Python adapter. The Rust
regex syntax excludes Python lookaround and backreferences. Invalid patterns
return an execution error. Applications supplying a connection keep control
of its functions.

With ASQUEEL_TEST_DSN targeting an isolated PostgreSQL instance and
ASQUEEL_DIALECT_CASES pointing to a temporary JSON file, run
`cargo test --locked --test raw_collections -- --include-ignored`.
The two composed_environment tests exercise a prepared UNION ALL and
count after three changes of environment on SQLite and PostgreSQL. Only
the live branch changes. Coincident values still produce two rows.
The adapter probes for literal REGEXP and literal flag IS TRUE with ~*
use independent expected text. Both Python adapters alter the literals,
so these probes do not count as strict parity or Asqueel grammar coverage.

### Checking the official execution record

Generate cases.json and model.tytx with the sibling official_cases.py.
In that directory run the raw official example with ASQUEEL_SKIP_TIMING=1
and ASQUEEL_PAROL_TRACE=1, saving stdout as rust.json and stderr as
par-trace. Run official_plain.py with the benchmark database in read-only
mode. It executes each Rust statement with its values, checks Python
bindings and cursor names and types, then compares ordered rows with
Python, plain SQL and oracle.sql in one repeatable-read snapshot.

From this crate, run
`python tests/support/official_evidence.py "$RUN" --check-mutations`
where RUN is the directory above. This checks the recorded results without
executing new queries. The example compiles a named plan and a prepared
query and asserts equal SQL and values. The audit requires both complete
traces to match, checks logical field and projection dispatch, and rejects
new parser reductions inside a reuse interval. Each pass has 192 root
reductions and 75 reuse intervals across the twenty reads. Fourteen
virtual_input markers describe their preceding WHERE reductions and
are counted separately. Plain and oracle names are informational.
The optional negative checks change scratch copies of eight result flags
and five trace properties. The output includes hashes of all five inputs.

### WORD labels and result conversion

WORD permits digits, underscores and Unicode letters. Raw SQL quotes
digit-leading and non-ASCII labels before deriving the result metadata.
Both the measure and its value can supply an alias. An ordinary alias
also accepts QUOTED_NAME. The two Bag macros and #TEMPLATE arguments
require WORD after AS. The macros.rs tests reject twelve illegal Bag
labels and eight malformed ordinary or template labels. The SQLite and
PostgreSQL tests fetch direct and derived Bag results.

With ASQUEEL_RAW_LIBRARY set to the current native build and the same
isolated connections as the other bridge tests, set ASQUEEL_WORD_REPORT
to an output JSON path and run
`python tests/support/word_aliases.py postgres sqlite duckdb mysql mssql`.
The test prevents Python compilation on Rust calls. It checks cursor
names, values, order, model metadata, Bag expansion and NULL payloads
for 2nd, 123 and città. Across 75 Rust reads, the Python compiler agreed
on all 30 aggregate reads. For fields and Bag projections, 18 Python
reads returned the same rows and cursor types but no compiled columns.
Python emitted invalid SQL for 27 digit-leading labels. MySQL accepted
2nd and rejected 123. These differences are recorded separately.

For a sibling official harness still pinned to genro-bag 0.1, the 0.2
run used a temporary Cargo binary manifest pointing directly to the
unchanged examples/official.rs in that checkout. Its dependencies were
this crate by path, genro-bag 0.2, serde_json 1 and sqlparser 0.64 with
the serde feature. This isolates the harness from the optimizer crate.
