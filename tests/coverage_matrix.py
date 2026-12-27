"""Generate a traceable inventory. A test family is not a parity claim."""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GUIDE = ROOT.parent / "asqueel" / "docs" / "guide"
OUT = ROOT / "docs" / "raw-coverage.md"


def evidence(section, name):
    if section in {"model", "options"}:
        if section == "model" and name in {"tables", "columns", "virtual_columns"}:
            return (
                "model_read_parity.py",
                "contenitori espliciti e impliciti, colonne fisiche, alias correlato e formula, sorgente originale e preparata",
                "proprietario errato in grammar_matrix.rs, riferimento al nome fisico come campo logico",
                "cinque motori. Le otto varianti dei tre contenitori convergono allo stesso TYTX a parità di gruppo e nomi",
            )
        if section == "model" and name in {"colgroup", "colgroup_arg"}:
            return (
                "model_read_parity.py",
                "valore predefinito col_dtype, col_size sovrascritto e numerazione del gruppo, campo correlato con nome fisico diverso",
                "tipo errato e ridefinizione incompatibile in keywords.rs",
                "letture su cinque motori. Nome, commento, dimensione e posizione del gruppo verificati solo a livello dichiarativo",
            )
        read_args = {
            "package_arg": "sqlprefix booleano o testuale e sqlschema. schema_defaults.py verifica lo schema omesso, il nome fisico condiviso e il join fra pacchetti",
            "table_arg": "sqlname esplicito, schema locale prioritario e chiave primaria. schema_defaults.py controlla la precedenza con dati omonimi",
            "column_arg": "sqlname, dtype, name_long e name_short su campo rinominato",
            "aliasColumn_arg": "name_short su alias di una relazione tra pacchetti",
            "formulaColumn_arg": "dtype e name_long su espressione aritmetica, select_matching su percorso correlato",
        }
        if section == "model" and name in read_args:
            return (
                "model_read_parity.py",
                read_args[name],
                "nome fisico usato come campo logico, grammar_matrix.rs per firme e duplicati",
                "cinque motori, sorgente originale e preparata. Altri attributi verificati strutturalmente",
            )
        # These option families have executable probes for the named
        # parameters in addition to the generic declaration checks.
        option = name.removesuffix("_arg")
        if option in {"archive", "broadcast", "retention", "enabled_when", "sysFields", "relidx"}:
            name = option
        if option in {"release", "sysrecords"}:
            return (
                "local_option_parity.py",
                "opzioni disattivate con handlers, records, masterfield e tag, lettura con e senza campi Bag",
                "espansione attiva rifiutata con la stessa diagnosi di Python, valori non validi in grammar_matrix.rs",
                "cinque motori. Nessun gestore eseguito o record inserito dalle opzioni",
            )
        if option in {"type", "counter", "df", "fullUpd"}:
            positive = {
                "type": "tipo locale con size, name_long e name_short, dimensione e nome breve ridefiniti sulla colonna",
                "counter": "scope testuale o lista, campo predefinito o personalizzato, ordine implicito",
                "df": "templates testuale o mappa, source sulla colonna, inclusione dei campi Bag",
                "fullUpd": "campo predefinito o personalizzato, inclusione nella proiezione e valori NULL",
            }
            return (
                "local_option_parity.py", positive[option],
                "duplicati e tipi errati in grammar_matrix.rs, scope incompatibile con gerarchia in option_parity.py",
                "32 combinazioni su cinque motori. Controllate le letture e i metadati esposti. Dimensione, assegnazioni e gestori non misurati dal SELECT",
            )
        if option == "hierarchical":
            return (
                "linked_hierarchy_parity.py",
                "linked_to locale e qualificato, ordine di dichiarazione, chiavi serial, serial4 e testuali, radici, counter e percorsi in entrambe le direzioni",
                "tabella assente, chiave virtuale o mancante. Anche depth non supportato e scope incompatibile in option_parity.py",
                "cinque motori, sorgente originale e preparata. parent e caption_field in option_parity.py",
            )
        if option == "attachments":
            return (
                "attachment_parity.py",
                "types e download, personalizzazione della tabella e contatore, filtro di cancellazione e catalogo condiviso",
                "16 rifiuti, inclusi schema riservato, chiave, vincoli e quattro dialetti non supportati",
                "PostgreSQL, originale e preparato. Opzione disabilitata sui cinque motori in local_option_parity.py",
            )
        if option == "numbering":
            return (
                "numbering_parity.py",
                "formato e periodo, codice fisso o da campo, data e ordine, flag, valore iniziale, metodo, parametri, opzione disabilitata",
                "24 diagnosi PostgreSQL su regole, riferimenti e cataloghi riservati",
                "cinque motori per letture applicative, cataloghi solo PostgreSQL. Nessuna assegnazione di numeri",
            )
        field_args = {
            "subQueryColumn_arg": "subquery_measures.py su cinque motori con SUM calcolata e DISTINCT, aggr=max, SUM con var, opzioni indipendenti in nested_policy_parity.py, JSON ordinato con limite su PostgreSQL e DuckDB",
            "compositeColumn_arg": "testo e intero, Unicode, NULL, proprietario assente, campo locale e correlato",
            "bagItemColumn_arg": "attributo XPath PostgreSQL, tag assente e NULL, rifiuto sugli altri motori",
            "pyColumn_arg": "metodo e alias py_method, required_columns lista e testo, esclusione da *",
            "virtualRelation_arg": "selezione ordinata, one_one con var e condizione. In virtual_inputs.py variabili della riga sorgente con media, scelta e parametri. In virtual_owner_scope.py var_* e #THIS su righe distinte oltre una relazione intermedia",
            "relation_arg": "percorso inverso, ordinamento predefinito e selettore, dichiarazioni di vincolo",
        }
        if name in field_args:
            return (
                "field_semantics.py",
                field_args[name],
                {
                    "subQueryColumn_arg": "modo non supportato e aggr multiplo in virtual_parity.py, pivot in subquery_measures.py, tipi aggr/mode in subqueries.rs",
                    "compositeColumn_arg": "colonna mancante e nome duplicato in virtual_parity.py",
                    "bagItemColumn_arg": "dialetto senza XPath e bagcolumn inesistente in virtual_parity.py",
                    "pyColumn_arg": "proiezione esplicita di un metodo Python",
                    "virtualRelation_arg": "ask e dipendenza ciclica in virtual_parity.py, espressione ciclica diretta in raw_collections.rs e campo assente in virtual_inputs.py e virtual_owner_scope.py",
                    "relation_arg": "attributi duplicati in grammar_matrix.rs",
                }[name],
                "cinque motori, sorgenti originali e preparate. Limiti Python su composite SQL Server e ordine JSON DuckDB in docs/parol.md",
            )
        descriptive = {
            "db_arg": "etichette e commento",
            "packages_arg": "percorso temporaneo vuoto",
            "driver_arg": "parametri di connessione PostgreSQL e SQLite",
            "extension_arg": "pg_trgm dichiarata su PostgreSQL",
            "constraint_arg": "CHECK e UNIQUE",
            "index_arg": "btree, ordine, predicato, tablespace, opclass e fillfactor",
        }
        if name in descriptive:
            return (
                "field_semantics.py",
                descriptive[name],
                "duplicazione di ogni attributo in grammar_matrix.rs",
                "strutturale con letture di controllo. Nessuna installazione, DDL o connessione tramite le opzioni",
            )
        search_args = {
            "fullTextCatalog_arg": "catalogo e lingua simple",
            "embeddingProfile_arg": "profilo con versione e firma diversa",
            "fullText_arg": "ricerca locale e documenti correlati, lingua, parent, enabled, name, document_type e preprocess",
            "embedding_arg": "emb_type e dichiarazione HNSW o IVFFlat",
        }
        if name in search_args:
            return (
                "search_parity.py",
                search_args[name],
                "opzioni di indice invalide in search_options.rs, parametri mancanti",
                "PostgreSQL pgvector, sorgenti originali e preparate. Nessuna creazione di indici o estrazione documentale",
            )
        if name.endswith("_arg"):
            return (
                "grammar_matrix.rs",
                "declared_arguments, attributi tipizzati",
                "duplicazione di ogni attributo",
                "sola dichiarazione, prefissi separati",
            )
        if name in {"driver", "connection_options"}:
            return (
                "grammar_matrix.rs",
                "connection_options, driver della connessione e reset",
                "dialetto, nome e combinazioni con dsn non ammessi",
                "dichiarazione PostgreSQL e SQLite, senza aprire connessioni",
            )
        if name == "reset":
            return (
                "grammar_matrix.rs",
                "reset_options e imperative_reset_is_scoped_and_atomic",
                "opzione sconosciuta o livello non valido",
                "rimozione per famiglia, riattivazione e metadati",
            )
        if name in {"embedding", "embeddingProfile"}:
            return (
                "search_options.rs",
                "dimensioni, HNSW, IVFFlat, ricerca vettoriale",
                "metodo, limiti, opzioni e tipi non ammessi",
                "PostgreSQL con pgvector, anche test_postgres_embeddings.py",
            )
        if name in {"fullText", "fullTextCatalog"}:
            return (
                "search_options.rs",
                "full_text_options, lingua, ordine di * nel catalogo e campo locale",
                "campo, lingua, database e catalogo non validi",
                "PostgreSQL, search_parity.py su modello originale e preparato, test_postgres_fulltext.py",
            )
        if name in {"archive", "broadcast", "retention", "enabled_when"}:
            return (
                "model_read_parity.py",
                "16 combinazioni di attivazione su 24 profili di nomi fisici, wildcard, formula e relazione",
                "grammar_matrix.rs, flag non booleano, colonne duplicate, giorni negativi o preferenza vuota",
                "cinque motori, sorgente originale e preparata. Solo effetti sulle letture",
            )
        if name == "sysFields":
            return (
                "option_parity.py",
                "256 combinazioni degli otto campi, group e group_name dichiarati, 16 ridefinizioni con sqlname e nome visualizzato, filtri e puntatore a sei chiavi Unicode",
                "35 dizionari non validi, conflitti di tipo, dimensione, indice, unicità e categoria",
                "record_pointer_parity.py e support/system_fields.py con modelli originali e preparati, cinque motori. Su SQL Server puntatori verificati sui valori attesi, Python non eseguibile",
            )
        if name in {"db_options", "package_options", "table_options"}:
            return (
                "option_parity.py",
                "128 combinazioni su tre livelli, ordine, filtri, tipi e campi generati",
                "41 modelli con errori di gerarchia e sysFields, grammar_matrix.rs per attributi e livelli",
                "cinque motori su modello originale e preparato, SQL Server confrontato anche con PostgreSQL, parametri non esaustivi",
            )
        if name.endswith("_options"):
            return (
                "grammar_matrix.rs",
                "dichiarazione di esempio",
                "attributo sconosciuto sul proprietario",
                "singole varianti da verificare",
            )
        if name == "cachedFetch":
            return (
                "option_parity.py",
                "catalogo su modelli originali e preparati, campi aggiuntivi conservati",
                "catalogo assente quando disattivato, grammar_matrix.rs per livello non valido",
                "Compilazione su cinque motori. grammar_matrix.rs esegue letture PG e SQLite",
            )
        if name == "relidx":
            return (
                "option_parity.py",
                "32 combinazioni con campo standard o personalizzato, relazione qualificata o locale, ordine e opzioni dichiarative",
                "disattivazione con colonne assenti e invalid_catalog_options in grammar_matrix.rs",
                "dettaglio e contatore master_xtd sul modello originale e preparato, PG, SQLite, DuckDB, MySQL e SQL Server",
            )
        keys = {
            "aliasColumn": ("alias a catena, campo correlato", "alias con campo assente"),
            "pyColumn": ("metodo dichiarato, lettura di * senza invocazione", "proiezione o filtro su campo Python"),
            "compositeColumn": ("composito locale e correlato", "membro inesistente, ripetuto e unicità duplicata"),
            "constraint": ("CHECK e UNIQUE con campi fisici", "clausola mancante, ripetizioni, campi sconosciuti e unicità duplicata"),
            "index": ("mappa ordinata con DESC e ordinamento implicito", "direzione non valida, duplicati e campi sconosciuti"),
            "bagItemColumn": ("lettura XML, attributi, XPath e relazioni su PG", "sorgente assente e indici non validi, SQLite rifiuta XPath"),
        }
        family = {"constraints": "constraint", "indexes": "index", "composites": "compositeColumn"}.get(name, name)
        if family in keys:
            scope = "PG e SQLite, originale e preparato, confronto SQL, metadati e righe"
            if family in {"constraint", "index", "compositeColumn"}:
                scope += ". Diagnostica del modello confrontata con Python, senza DDL"
            return ("virtual_parity.py", *keys[family], scope)
        if name == "requires":
            return (
                "grammar_matrix.rs", "package_requirements, nomi singoli e liste",
                "stringhe vuote, separatori, valori non testuali e proprietario errato",
                "virtual_parity.py su PG e SQLite con package richiesto presente, senza risoluzione di dipendenze esterne",
            )
        if name in {"extensions", "extension"}:
            return (
                "virtual_parity.py", "modello PostgreSQL con estensione dichiarata",
                "grammar_matrix.rs, proprietario e attributo errati",
                "SELECT su modello originale e preparato, nessuna installazione di estensioni",
            )
        if name in {"model", "db", "packages", "package", "table", "column", "relation"}:
            return (
                "model_read_parity.py",
                "relazione fra pacchetti, nomi fisici, metadati, righe con NULL e duplicati",
                "nome fisico sconosciuto come campo logico, grammar_matrix.rs per proprietario e attributi",
                "cinque motori, sorgente originale e preparata, solo letture",
            )
        if name == "virtualRelation":
            return (
                "raw_collections.rs",
                "limite, query, HAVING e limite assegnato alla raccolta corretta. In virtual_inputs.py espressioni della riga sorgente e riuso del valore. In projected_key_parity.py espansione di *, alias, chiavi esterne e gruppi con più chiavi",
                "grammar_matrix.rs, limiti e opzioni. Cicli diretti, formula ricorsiva, campo mancante e chiamata incompleta. In projected_key_parity.py chiavi nascoste, calcolate o di altra tabella, gruppi incompleti e navigazione non ammessa",
                "PG e SQLite in virtual_parity.py. Cinque motori in virtual_inputs.py con 60 letture, 10 confronti diretti, 50 controlli Python equivalenti e 20 rifiuti. In virtual_owner_scope.py 100 letture su cinque motori, 10 pari, 80 risultati Python diversi e 10 rifiuti Python. 90 controlli equivalenti separati e 30 negativi. In projected_key_parity.py 120 letture, 100 rifiuti concordi, tipi cursore concordi, quattro controlli BIGINT e due letture degli estremi con segno su MySQL",
            )
        if name == "formulaColumn":
            return (
                "application_inputs.rs",
                "formula dinamica e attributi di metodo",
                "collisioni, formule vuote, attributi non validi",
                "PG e SQLite, raw_dialects.py per MySQL, DuckDB e SQL Server",
            )
        if name == "subQueryColumn":
            return (
                "subquery_measures.py",
                "aggr e modi in virtual_parity.py, filtri indipendenti in nested_policy_parity.py, SUM calcolata, DISTINCT e formula. In distinct_collections.py deduplicazione prima di LIMIT e OFFSET per JSON, JSON legacy e join",
                "pivot, aggr multiplo, conflitto con mode, opzioni duplicate, tipi non validi (subqueries.rs)",
                "PG e SQLite, misure anche su DuckDB, MySQL e SQL Server. In distinct_collections.py 288 letture tra PostgreSQL, SQLite e DuckDB. Otto divergenze di ordine Python su DuckDB senza DISTINCT",
            )
        if name == "options":
            return ("grammar_matrix.rs", "contenitore", "livello errato", "struttura")
        return (
            "grammar_matrix.rs",
            "declaration_pairs",
            "proprietario e attributo errati",
            "struttura, espansione da verificare",
        )
    if section == "query":
        if name in {"base_kw", "derived_kw", "params", "param_item", "shared", "common"}:
            return (
                "raw_steps.rs",
                "parametri diretti e sqlparams con nomi omonimi fra SELECT, proiezioni testuali e in lista. query_clause_parity.py per pagine, predicati, raggruppamenti e conteggi",
                "parametri duplicati o riservati, collisione con __filter_0, conflitto fra opzioni equivalenti, colonne vuote e valori non testuali, clausole non valide in query_clause_parity.py",
                "SQLite su API JSON. support/binding_bridge.py confronta Python, libreria Rust e richieste dirette su cinque motori. support/keyword_warnings.py verifica avvisi per parametri inutilizzati, letture, conteggi e rifiuti su cinque motori. rowidx come valore, NULL, mapping e parametro di CTE. raw_steps.rs distingue il rifiuto del compilatore e la numerazione delle istantanee. support/search_bridge.py verifica rowidx nei predicati di ricerca su PostgreSQL",
            )
        if name == "cte":
            return (
                "query_clause_parity.py",
                "CTE condivisa, due rami e parametri omonimi, PostgreSQL al limite di 63 byte",
                "nomi non validi, PostgreSQL a 64 byte, hint non supportati, collisioni in composition.rs e CTE scollegate in raw_steps.rs",
                "cinque motori, MATERIALIZED e NOT MATERIALIZED su PG, SQLite e DuckDB. In support/raw_step_bridge.py CTE annidate condivise con lettura e conteggio via libreria nativa su SQLite",
            )
        if name in [
            "query",
            "intersection",
            "additive",
            "chain",
            "primary",
            "table_ref",
            "set_call",
            "set_method",
            "derived",
            "derived_args",
            "derived_pos",
        ]:
            return (
                "query_clause_parity.py",
                "quattro operazioni insiemistiche e derivata, pagine interne ed esterne, raggruppamento e parametri omonimi",
                "navigazione ambigua in composed_reads_parity.py e sessioni diverse in composition.rs, riferimenti in avanti e riuso improprio in raw_steps.rs",
                "cinque motori tramite API Rust, varianti posizionali del chiamante Python separate. support/operand_order.py esegue 160 coppie di letture e conteggi e verifica 80 ordinamenti errati negli operandi e nei conteggi",
            )
        if name in [
            "base",
            "base_args",
            "base_pos",
            "base_where",
            "filters",
            "filter_item",
        ]:
            return (
                "keywords.rs",
                "letterali, liste e parametri",
                "filtri vuoti, duplicati",
                "SQLite, API Rust",
            )
        if name == "policy":
            return (
                "policy_lock.rs",
                "filtri di partizione, bozze, cancellazioni, cambi di sessione e 12 profili esterni per 8 interni in nested_policy_parity.py sui cinque motori. Liste, NULL e precedenza del tenant corrente in tenant_list_parity.py",
                "alias duplicati, flag e liste non validi, sei errori di opzioni nelle sottoquery e lista scalare rifiutata in preparazione",
                "PG e SQLite con CTE e conteggi, MySQL, DuckDB e SQL Server con raw_dialects.py",
            )
        if name == "lock":
            return (
                "policy_lock.rs",
                "NOWAIT, SKIP LOCKED, conteggio, transazione aperta e nuova",
                "contesa, modalità e combinazioni non supportate",
                "due connessioni PG, SQLite e MySQL, SQL Server con UPDLOCK e ROWLOCK senza contesa, compilazione DuckDB",
            )
        if name in ["predicate", "page", "flag", "boolean"]:
            return (
                "query_clause_parity.py",
                "proiezioni, pagine, predicati, DISTINCT, GROUP BY, HAVING, bagFields e piani di conteggio",
                "limite, offset e flag non validi, select_parity.py per le clausole di blocco",
                "cinque motori, letture ordinate e conteggi senza ordine. support/page_bridge.py esegue pagine annidate, CTE, parametri di ordinamento e conteggi sulla libreria nativa",
            )
    if section == "query" or name in [
        "search",
        "input",
        "channel",
        "score",
        "rank_args",
        "weights",
    ]:
        return (
            "search_parity.py",
            "ricerca testuale e vettoriale, search_variants.py verifica 20 alternative di lingua, canali, pesi, normalizzazione ed estratti",
            "limiti, valori nulli, vettori, collisioni nei parametri, canale duplicato o mancante",
            "PostgreSQL, anche search_options.rs. Distanza R e OID 701, predicato B. support/search_bridge.py esegue i tre costruttori JSON su modelli originali e preparati con parametri, CTE, UNION ALL e conteggio" if section=="query" else "PostgreSQL, anche search_options.rs. Distanza R e OID 701, predicato B",
        )
    if name in ["filter", "bound", "simple"]:
        return (
            "period.rs",
            "date, valori simbolici, cambio dei limiti al riuso, macro_variants.py con e senza due punti",
            "periodi non validi",
            "anche in_range.rs",
        )
    if name == "environment":
        return (
            "application_inputs.rs",
            "chiave, metodo, cambio del valore e conteggio, macro_variants.py per priorità e valore di riserva sui cinque motori",
            "chiave mancante o valore di metodo nullo",
            "PG e SQLite, raw_dialects.py per MySQL, DuckDB e SQL Server",
        )
    if name in ["bag", "template"]:
        bag = name == "bag"
        return (
            "parol_cases.tsv",
            "#BAG e #BAGCOLS, casi 11 e 70 e macro_variants.py con e senza alias. In support/word_aliases.py 30 letture con ricostruzione Bag e colonne separate anche per alias numerici o Unicode" if bag else "#TEMPLATE con alias, caso 27, e due campi in macro_variants.py sui cinque motori",
            "caso 144, argomento mancante. In macros.rs 12 alias vietati per le due macro, inclusi nomi quotati" if bag else "caso 146, stringa mancante",
            "cinque motori, macros.rs per conversioni PG e SQLite"
            if bag else "PG, SQLite, DuckDB, MySQL. SQL Server concorde con due campi, nel caso 27 Python genera CONCAT con un argomento. Due ulteriori letture SQL Server con singolo segnaposto in support/parol_effects.py, errore 189 di Python",
        )
    if name in {"choice", "result", "selector"}:
        return (
            "collection_effects.py",
            "18 combinazioni di condizione, ordine e spareggio in choice_variants.py. Quattro risultati di selezione in selector_result_parity.py sui cinque motori, spareggi espliciti e impliciti, filtro quotato, annidamento e limite. Anche raw_collections.rs con selector_retains_leaf_metadata, origine e tipo con annidamento e relazione derivata, retained_order con parametro e spareggio, IMPLICIT con due relazioni a riga singola. In named_choice_parity.py selezione nominata seguita da un estremo, una misura o un secondo selettore. In projected_key_parity.py chiavi esposte anche dopo espansione della proiezione",
            "choice_variants.py con cinque diagnosi uguali a Python, malformed_collections, criteri duplicati o incompleti, passaggio mancante o a molti dopo il selettore in multihop_parity.py. In named_choice_parity.py 320 diagnosi confrontate con Python per percorsi e chiamate su selezioni singole",
            "risultati attesi per proprietario e parametri variabili sui cinque motori. Proiezione derivata e ordine con testo UTF-8 eseguiti su PG e SQLite e da raw_dialects.py su DuckDB, MySQL e SQL Server. In named_choice_parity.py 70 letture concatenate, 200 selezioni dirette e 10 riesecuzioni con parametro modificato sui cinque motori. In member_parity.py 350 letture e tipi del cursore concordi, spareggi con ordine ereditato o esplicito",
        )
    if name in [
        "exists",
        "scalar",
        "scalar_call",
        "numeric",
        "operand",
        "terms",
        "options",
        "option",
    ]:
        return (
            "collection_effects.py",
            "COUNT, SUM e AVG con duplicati e DISTINCT, EXISTS con soglia e NULL. Anche raw_collections.rs con aggregati, EXISTS annidati con #THIS e parametro, condizione quotata e filtro su proiezione raggruppata, operando DISTINCT con parametro e selettore annidato dopo testo UTF-8",
            "malformed_collections con #THIS sul proprietario errato, test_scalar.py, verifica del riuso in parol_trace_checks.py",
            "valori attesi indipendenti sui cinque motori, in choice_variants.py verifica di parametri riusati e NULL. Operando e filtri annidati su cinque motori tramite raw_collections.rs e raw_dialects.py. In support/parol_mssql_types.py verifica SQL Server di tipo nativo e nullabilità, inclusi EXISTS e NOT EXISTS con predicati misti in raw_dialects.py. Altre combinazioni parziali",
        )
    if name in ["bundle", "bundle_name", "ordering", "item", "measure", "value"]:
        return (
            "multihop_parity.py",
            "aggregate, join, JSON, XML e riuso delle espressioni nelle misure. In bundle_variants.py controlli indipendenti di ordine, stringhe vuote, NULL ed escape. Divergenza sugli alias aggregati tra virgolette registrata separatamente. Alias espliciti interni ed esterni verificati da measure_names.py. In scalar_order.py ordine condiviso dalle misure numeriche, incluse relazioni annidate sui cinque motori. Anche ordine condiviso fra join e JSON con count in bundle_order_parity.py su PostgreSQL, SQLite e DuckDB",
            "argomenti e ordine errati, 60 rifiuti in scalar_order.py inclusi aggr(), parametri riservati e campi sconosciuti, tracce alterate in parol_trace_checks.py. In virtual_parity.rs rifiuto di asterisco e modificatori multipli anche dopo una virgola. In support/measure_rejections.py 24 rifiuti Rust, 2 rifiuti Python e 22 SQL Python respinti da PostgreSQL",
            "PG e SQLite, pivot numerico con selettore annidato sui cinque motori in raw_collections.rs e raw_dialects.py. ALL, DISTINCT e moltiplicazione nella stessa misura in subquery_measures.py su cinque motori. Formati dipendenti dal dialetto",
        )
    if name in [
        "pivot",
        "dimension",
        "part",
        "domain",
        "integers",
        "integer",
        "labels",
    ]:
        return (
            "collection_effects.py",
            "intervallo semiaperto, interi negativi, etichette in ordine esplicito, sei parti temporali con timestamp valorizzato e NULL",
            "duplicati, dominio misto, intervallo vuoto, WEEK escluso in raw_collections.rs. Dieci rifiuti in bundle_variants.py inclusi alias con spazi e limite di 1024 colonne",
            "conteggi indipendenti su cinque motori, sorgente TYTX, precisione dei secondi intera. In measure_names.py nomi generati entro 63 byte UTF-8, collisioni con nomi espliciti, suffissi condivisi dopo casefold e domini Unicode. Su SQL Server i conteggi Unicode sono verificati sui dati per una divergenza Python",
        )
    if name in ["formula", "owner", "named_query"]:
        return (
            "model_read_parity.py",
            "formula #matching + #THIS.id con select_matching su #THIS.@owner.id e proprietario assente",
            "sottoquery non valida in virtual_parity.py, #THIS su campo del proprietario errato in raw_collections.rs",
            "formula e riferimento correlato sui cinque motori. Altre varianti e negativi su PG e SQLite",
        )
    if name in ["reference", "field", "related", "path", "edge"]:
        return (
            "multihop_parity.py",
            "relazioni e alias, percorso ricorsivo dopo collegamento nullable con ordine e separatore parametrizzato. In relation_path_parity.py proprietario assente con chiave NULL o inesistente, conteggio zero e somma NULL",
            "percorso sconosciuto anche dopo un primo collegamento valido",
            "PG, anche select.rs su SQLite. Su cinque motori 30 confronti e 160 righe con modello originale e preparato",
        )
    if name in {"sort", "order_by"}:
        return (
            "collection_order_parity.py",
            "posizioni, alias omonimo, NULLS FIRST/LAST e chiavi miste con e senza LIMIT. In list_variants.py spareggi alla seconda e terza chiave. In support/parol_effects.py inversione della prima o seconda chiave e campo assente con le stesse riduzioni sui cinque motori. In distinct_order.py alias, posizioni, campo calcolato e NULLS FIRST/LAST con paginazione",
            "posizioni 0 e 3 su due colonne, anche dopo una chiave calcolata. Con DISTINCT il campo fisico non proiettato è respinto su PostgreSQL e SQL Server",
            "PostgreSQL, SQLite e DuckDB. Anche MAX, seconda chiave e campo assente in raw_collections.rs sui cinque motori. In distinct_order.py 210 letture con risultati attesi, 126 confronti diretti e 84 errori di sintassi del riferimento Python su MySQL e SQL Server",
        )
    clauses = {
        "columns": ("quattro proiezioni", "seconda colonna sconosciuta"),
        "projection": ("campo e MAX", "campo sconosciuto con alias"),
        "alias": ("alias semplice, virgolette e delimitatore raddoppiato in choice_variants.py. In identifier_parity.py 70 letture con nomi letterali sui cinque motori, con confronto di nomi, tipi e valori. Rifiuti Python e delimitatori letterali della misura sono registrati separatamente. In support/word_aliases.py 75 letture Rust sui cinque motori con 2nd, 123 e città. Python concorda sui 30 aggregati, omette 18 descrizioni delle colonne e genera 27 SQL non validi", "virgolette aperte. In macros.rs otto rifiuti lessicali di alias dopo AS in proiezione e in #TEMPLATE"),
        "where": ("esclusione per id", "campo assente nel filtro"),
        "having": ("COUNT con OR e NULL", "campo assente in MAX"),
        "group_by": ("fino a tre chiavi con duplicati e somma NULL in list_variants.py. Due coppie in support/parol_effects.py con cardinalità diverse su cinque motori", "seconda chiave assente"),
        "term": ("DESC e ASC", "secondo termine errato"),
        "expression": ("COUNT e MAX in disgiunzione", "parentesi aperta"),
        "atom": ("campo e parametro. In support/parol_effects.py coppie con risultati distinti per owner, template, environment, named query e filtro su cinque motori, ricerca su PostgreSQL. In raw_collections.rs prove operator_literals su PostgreSQL e SQLite con nomi, testo e parametri omonimi agli operatori, verifica della precedenza su SQLite, regexp con parametro valido e non valido e composed_environment con duplicati e conteggio. In dollar_literals.py 118 letture su PostgreSQL, DuckDB e SQL Server con stringhe SQL native, alias, formule, commenti annidati e clausole di raggruppamento. 24 confronti diretti concordi, 94 rifiuti del riferimento Python. I token nativi non contano come azioni semantiche Asqueel", "campo sconosciuto. In raw_collections.rs riferimento mancante dopo il delimitatore, delimitatori aperti o discordanti, chiusura dei commenti secondo il dialetto"),
        "arguments": ("COALESCE con MAX e zero, NULLIF e ABS in choice_variants.py", "parentesi aperta"),
        "parameter": ("skip e minimum. In field_parameter_parity.py 84 letture, incluse 30 derivate, con campo come valore WHERE, colonne fisiche, stringhe, commenti e cast. 70 letture concordi, 14 SQL Python non validi", "missing segnalato tra i non associati. In where_clause.rs nessun consumo nei soli identificatori, cast o commenti"),
    }
    positive, negative = clauses[name]
    return (
        "raw_collections.rs",
        "clause_query, " + positive,
        "malformed_clauses, " + negative,
        "PG, SQLite, DuckDB, MySQL e SQL Server",
    )


def render():
    lines = [
        "# Copertura del traduttore Rust",
        "",
        "Ogni riga corrisponde a una produzione EBNF. Le due colonne di prova indicano la famiglia esercitata. Una verifica strutturale riguarda solo la costruzione del modello. declaration_pairs esercita tutti i genitori dichiarati per ciascun elemento. Una prova di famiglia non garantisce tutte le alternative, tutti i parametri o tutti i dialetti. PG indica PostgreSQL. Il confronto usa ASQUEEL_RAW_SQL=1 dove previsto.",
        "",
    ]
    for section in ("model", "options", "expressions", "query"):
        path = GUIDE / f"{section}.ebnf"
        rules = list(re.finditer(r"^(\w+)\s*::=", path.read_text(), re.MULTILINE))
        lines.extend(
            [
                f"## {path.name} · {len(rules)} produzioni",
                "",
                "| Produzione | Prova positiva | Prova negativa | Test | Ambito |",
                "|---|---|---|---|---|",
            ]
        )
        for rule in rules:
            name = rule[1]
            test, positive, negative, status = evidence(section, name)
            assert (ROOT / "tests" / test).exists()
            lines.append(
                f"| `{name}` | {positive} | {negative} | [{test}](../tests/{test}) | {status} |"
            )
        lines.append("")
    import json

    elements = json.loads((ROOT / "grammar/configuration-grammar.json").read_text())[
        "elements"
    ]
    lines.extend(
        [
            "## Parametri tipizzati del modello e delle opzioni",
            "",
            "[declared_arguments](../tests/grammar_matrix.rs) verifica ogni parametro della firma esportata con un valore di esempio e con un duplicato. Per le firme chiuse verifica anche il rifiuto di un numero frazionario negativo. Questo controllo di tipo esclude object e index.columns. Le famiglie variabili come `var_*` richiedono prove separate.",
            "",
            "| Elemento | Parametri controllati | N. |",
            "|---|---|---|",
        ]
    )
    total = 0
    for tag, spec in elements.items():
        if tag in {"dataController", "dataSetter", "dataFormula"}:
            continue
        keys = [
            p["name"]
            for p in spec["attributes"]["parameters"]
            if p["kind"] != "var_keyword"
        ]
        if keys:
            total += len(keys)
            labels = ", ".join(f"`{key}`" for key in keys)
            lines.append(f"| `{tag}` | {labels} | {len(keys)} |")
    lines.extend(
        [
            "",
            f"Totale di {total} parametri. Il controllo dei tipi non dimostra l’effetto sul risultato SQL.",
            "",
        ]
    )
    return "\n".join(lines)


if __name__ == "__main__":
    if "--write" in sys.argv:
        OUT.write_text(render())
    assert OUT.read_text() == render()
