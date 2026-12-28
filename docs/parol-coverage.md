# Espressioni Asqueel e Parol

Ogni riga corrisponde a una riduzione del parser generato, inclusi i rami vuoti e le ripetizioni. I numeri delle prove corrispondono alle righe di `tests/parol_cases.tsv`.

Visita indica una riduzione osservata con il parser isolato. Piano richiede la stessa sequenza completa di riduzioni, inclusi clausola e ordine, durante la compilazione Rust con esito positivo e un evento semantico diretto o contenitore sulla riduzione. PG richiede esecuzione su tre configurazioni di dati. Parità richiede anche il confronto con Python di valori e tipi dei parametri, nomi, OID e righe ordinate con duplicati e NULL sullo stesso modello TYTX. Questi controlli non certificano la correttezza semantica di ogni nodo. SQL_TOKEN resta escluso dai conteggi di piano e PG. Un rifiuto o errore di esecuzione riguarda l’intero caso, la causa può risiedere in un altro nodo.

La mutazione sostituisce un terminale all’inizio della riduzione o ne inserisce uno nel ramo vuoto. Il numero identifica il caso di partenza. Un rifiuto del parser su questo flusso di token non verifica il lexer né il messaggio diagnostico del compilatore.

Azione conta i casi compilati in cui il traduttore ha interpretato direttamente il nodo indicato. Azione PG richiede anche parità con Python. Contesto PG include anche i sottoalberi di operazioni interpretate diverse dalla clausola radice. Clausola PG registra separatamente le riduzioni comprese in una clausola interpretata. Uno zero indica assenza di prova diretta, anche per produzioni strutturali o riferimenti risolti successivamente. Gli eventi sono associati al sottoalbero con gli indici di riduzione di Parol.

Nome errato conta i rifiuti di Rust e Python dopo la sostituzione di un solo nome in una prova positiva, senza variazione dei terminali o delle riduzioni. Antenato conta separatamente le mutazioni in un discendente verificato. Il rifiuto non prova che l’antenato abbia effettuato il controllo. Nome PG indica un identificatore SQL nativo rifiutato dal database. I numeri delle mutazioni sono in parol.json.

Raccolte indica le prove aggiuntive con azione diretta, risultati attesi indipendenti e confronto con Python. Coppie indica le coppie con risultati diversi in cui la riduzione è presente solo da un lato, anche in un sottoalbero. Una coppia può variare più riduzioni. Le due colonne non modificano i conteggi del corpus principale. I dettagli per motore sono in collection_effects in parol.json.

|Produzione|Alternativa generata|Visite|Piano|PG|Parità|Azione|Azione PG|Contesto PG|Clausola PG|Nome errato|Antenato|Nome PG|Raccolte|Coppie|Mutazione respinta|Caso respinto|Errore PG|
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---|
|columns|`Columns: Projection ColumnsList;`|101|91|90|90|91|90|90|90|0|195|0|0|0|1|35, 42, 43, 48, 49, 53, 58, 101, 158, 159|72|
|columns|`ColumnsList: ColumnsList ',' Projection;`|10|10|10|10|0|0|2|10|0|16|0|0|0|8|—|—|
|columns|`ColumnsList: ;`|101|91|90|90|0|0|2|90|0|0|0|0|0|1|35, 42, 43, 48, 49, 53, 58, 101, 158, 159|72|
|projection|`Projection: '*';`|1|1|1|1|1|1|1|1|0|0|0|0|0|54|—|—|
|projection|`Projection: Bundle;`|26|24|24|24|24|24|24|24|0|52|0|0|0|4|35, 58|—|
|projection|`Projection: Bag;`|2|2|2|2|2|2|2|2|0|2|0|0|0|11|—|—|
|projection|`Projection: Expression ProjectionOpt;`|75|67|66|66|65|64|66|66|0|145|0|0|0|1|42, 43, 48, 49, 53, 101, 158, 159|72|
|projection|`ProjectionOpt: Alias;`|35|35|35|35|0|0|35|35|0|0|0|0|0|8|—|—|
|projection|`ProjectionOpt: ;`|44|36|35|35|0|0|35|35|0|0|0|0|0|1|42, 43, 48, 49, 53, 101, 158, 159|72|
|alias|`Alias: 'AS' AliasGroup;`|52|51|51|51|34|34|51|51|0|0|0|27|0|4|58|—|
|alias|`AliasGroup: 'WORD';`|51|50|50|50|0|0|50|50|0|0|0|0|0|4|58|—|
|alias|`AliasGroup: 'QUOTED_NAME';`|2|2|2|2|0|0|2|2|0|0|0|0|0|55|—|—|
|where|`Where: Expression;`|15|15|14|14|15|14|14|14|0|22|0|0|0|18|—|39|
|having|`Having: Expression;`|1|1|1|1|1|1|1|1|0|1|0|0|0|25|—|—|
|group_by|`GroupBy: Expression GroupByList;`|1|1|1|1|1|1|1|1|0|3|0|0|0|26|—|—|
|group_by|`GroupByList: GroupByList ',' Expression;`|1|1|1|1|0|0|0|1|0|2|0|0|0|26|—|—|
|group_by|`GroupByList: ;`|1|1|1|1|0|0|0|1|0|0|0|0|0|26|—|—|
|order_by|`OrderBy: Sort OrderByList;`|3|3|3|3|3|3|3|3|0|7|0|0|0|24|—|—|
|order_by|`OrderByList: OrderByList ',' Sort;`|3|3|3|3|0|0|0|3|0|3|0|0|0|24|—|—|
|order_by|`OrderByList: ;`|3|3|3|3|0|0|0|3|0|0|0|0|0|24|—|—|
|sort|`Sort: Term SortOpt;`|3|3|3|3|3|3|3|3|0|7|0|0|0|24|—|—|
|sort|`SortOpt: 'NULLS' SortOptGroup;`|2|2|2|2|0|0|2|2|0|0|0|0|0|24|—|—|
|sort|`SortOptGroup: 'FIRST';`|1|1|1|1|0|0|1|1|0|0|0|0|0|83|—|—|
|sort|`SortOptGroup: 'LAST';`|1|1|1|1|0|0|1|1|0|0|0|0|0|24|—|—|
|sort|`SortOpt: ;`|3|3|3|3|0|0|3|3|0|0|0|0|0|24|—|—|
|term|`Term: Expression TermOpt;`|20|18|18|18|18|18|18|18|0|27|0|15|0|3|43, 158|—|
|term|`TermOpt: TermOptGroup;`|8|8|8|8|0|0|8|8|0|0|0|0|1|9|—|—|
|term|`TermOptGroup: 'ASC';`|4|4|4|4|0|0|4|4|0|0|0|0|1|83|—|—|
|term|`TermOptGroup: 'DESC';`|8|8|8|8|0|0|8|8|0|0|0|0|2|9|—|—|
|term|`TermOpt: ;`|14|12|12|12|0|0|11|12|0|0|0|0|1|3|43, 158|—|
|formula|`Formula: Expression;`|7|7|6|6|7|6|6|6|0|6|0|0|0|27|—|38|
|expression|`Expression: Atom ExpressionList;`|108|100|97|97|0|0|79|97|0|195|0|0|2|1|42, 43, 48, 49, 53, 101, 158, 159|38, 39, 72|
|expression|`ExpressionList: ExpressionList Atom;`|33|32|30|30|0|0|23|30|0|18|0|0|1|1|53|38, 39|
|expression|`ExpressionList: ;`|108|100|97|97|0|0|79|97|0|0|0|0|2|1|42, 43, 48, 49, 53, 101, 158, 159|38, 39, 72|
|atom|`Atom: Reference;`|76|70|68|68|0|0|61|68|0|104|0|0|2|1|42, 43, 48, 49, 53, 158|38, 39|
|atom|`Atom: Parameter;`|10|10|9|9|0|0|7|9|0|0|0|0|1|1|—|39|
|atom|`Atom: Owner;`|2|2|2|2|0|0|0|2|0|3|0|0|0|23|—|—|
|atom|`Atom: Exists;`|6|6|6|6|0|0|4|6|0|11|0|0|0|1|—|—|
|atom|`Atom: Scalar;`|25|21|21|21|0|0|21|21|0|49|0|0|0|2|48, 49, 53, 101|—|
|atom|`Atom: Choice;`|22|19|19|19|0|0|19|19|0|67|0|0|0|3|43, 158, 159|—|
|atom|`Atom: Template;`|1|1|1|1|0|0|0|1|0|1|0|0|0|27|—|—|
|atom|`Atom: Environment;`|2|2|2|2|0|0|0|2|0|0|0|0|0|29|—|—|
|atom|`Atom: NamedQuery;`|1|1|1|1|0|0|0|1|0|0|0|0|0|28|—|—|
|atom|`Atom: Filter;`|4|4|4|4|0|0|0|4|0|3|0|0|0|19|—|—|
|atom|`Atom: Search;`|4|4|4|4|0|0|0|4|0|6|0|0|0|21|—|—|
|atom|`Atom: Score;`|11|11|10|10|0|0|10|10|0|3|0|0|0|12|—|72|
|atom|`Atom: 'SQL_TOKEN';`|38|0|0|0|0|0|0|0|0|0|0|0|0|1|53, 101|—|
|atom|`Atom: '(' AtomOpt ')';`|11|11|11|11|0|0|7|11|0|10|0|0|0|25|—|—|
|atom|`AtomOpt: Arguments;`|10|10|10|10|0|0|6|10|0|10|0|0|0|25|—|—|
|atom|`AtomOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|116|—|—|
|arguments|`Arguments: Expression ArgumentsList;`|10|10|10|10|0|0|6|10|0|10|0|0|0|25|—|—|
|arguments|`ArgumentsList: ArgumentsList ',' Expression;`|6|6|6|6|0|0|3|6|0|0|0|0|0|28|—|—|
|arguments|`ArgumentsList: ;`|10|10|10|10|0|0|6|10|0|0|0|0|0|25|—|—|
|reference|`Reference: Field;`|102|95|92|92|50|47|92|92|0|124|0|37|0|1|35, 43, 48, 49, 53, 58, 158|38, 39, 72|
|reference|`Reference: Related;`|4|3|3|3|3|3|3|3|0|7|0|0|0|8|42|—|
|field|`Field: '$' 'WORD';`|102|95|92|92|50|47|92|92|124|0|0|37|0|1|35, 43, 48, 49, 53, 58, 158|38, 39, 72|
|related|`Related: Path '.' 'FIELD_NAME';`|6|5|5|5|3|3|5|5|5|6|0|0|0|8|42|—|
|path|`Path: Edge;`|82|72|72|72|71|71|72|72|0|87|0|37|0|1|35, 42, 43, 48, 49, 53, 58, 101, 158, 159|—|
|path|`Path: Path '.' Edge;`|2|1|1|1|1|1|1|1|0|2|0|0|0|43|43|—|
|edge|`Edge: '@' 'WORD';`|82|72|72|72|71|71|72|72|88|0|0|37|0|1|35, 42, 43, 48, 49, 53, 58, 101, 158, 159|—|
|parameter|`Parameter: ':' 'WORD';`|14|14|13|13|4|4|11|13|0|0|0|0|1|1|—|39|
|owner|`Owner: '#THIS.' OwnerGroup;`|2|2|2|2|2|2|2|2|0|3|0|0|0|23|—|—|
|owner|`OwnerGroup: 'WORD';`|1|1|1|1|0|0|1|1|1|0|0|0|0|126|—|—|
|owner|`OwnerGroup: Related;`|1|1|1|1|0|0|1|1|0|2|0|0|0|23|—|—|
|named_query|`NamedQuery: '#' 'QUERY_NAME';`|1|1|1|1|1|1|1|1|0|0|0|0|0|28|—|—|
|exists|`Exists: Path '.exists' '(' ExistsOpt ')';`|6|6|6|6|6|6|6|6|0|11|0|2|0|1|—|—|
|exists|`ExistsOpt: Expression;`|5|5|5|5|0|0|5|5|0|5|0|0|1|1|—|—|
|exists|`ExistsOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|1|69|—|—|
|scalar|`Scalar: Path '.' ScalarCall;`|27|23|23|23|21|21|23|23|0|53|0|9|0|2|48, 49, 53, 101|—|
|scalar_call|`ScalarCall: 'count' '(' ScalarCallOpt ')';`|7|7|7|7|7|7|7|7|0|1|0|3|0|41|—|—|
|scalar_call|`ScalarCall: Numeric '(' Operand ')';`|24|20|20|20|18|18|20|20|0|24|0|6|0|2|48, 49, 53, 101|—|
|scalar_call|`ScalarCallOpt: Operand;`|1|1|1|1|0|0|1|1|0|1|0|0|1|61|—|—|
|scalar_call|`ScalarCallOpt: ;`|6|6|6|6|0|0|6|6|0|0|0|0|1|41|—|—|
|numeric|`Numeric: 'sum';`|26|22|22|22|17|17|22|22|0|0|0|3|0|4|48, 49, 53, 101|—|
|numeric|`Numeric: 'avg';`|5|4|4|4|4|4|4|4|0|0|0|3|0|30|48|—|
|numeric|`Numeric: 'min';`|2|2|2|2|2|2|2|2|0|0|0|2|1|63|—|—|
|numeric|`Numeric: 'max';`|2|2|2|2|2|2|2|2|0|0|0|2|1|2|—|—|
|operand|`Operand: OperandOpt Expression;`|25|21|21|21|19|19|21|21|0|25|0|8|1|2|48, 49, 53, 101|—|
|operand|`OperandOpt: 'DISTINCT';`|3|2|2|2|2|2|2|2|0|0|0|3|3|49|49|—|
|operand|`OperandOpt: ;`|22|19|19|19|0|0|19|19|0|0|0|0|4|2|48, 53, 101|—|
|choice|`Choice: Path '.' Selector '.' ChoiceResult;`|22|19|19|19|19|19|19|19|0|67|0|16|0|3|43, 158, 159|—|
|result|`ChoiceResult: 'WORD';`|19|16|16|16|14|14|16|16|16|0|0|12|0|3|43, 158, 159|—|
|result|`ChoiceResult: Related;`|1|1|1|1|1|1|1|1|0|2|0|1|0|68|—|—|
|result|`ChoiceResult: Choice;`|2|2|2|2|2|2|2|2|0|6|0|2|0|10|—|—|
|result|`ChoiceResult: Scalar;`|2|2|2|2|2|2|2|2|0|4|0|1|0|67|—|—|
|selector|`Selector: SelectorGroup '(' Terms ')';`|11|10|10|10|10|10|10|10|0|14|0|9|0|3|43|—|
|selector|`SelectorGroup: '@min';`|5|5|5|5|5|5|5|5|0|0|0|3|2|10|—|—|
|selector|`SelectorGroup: '@max';`|8|7|7|7|7|7|7|7|0|0|0|7|1|3|43|—|
|selector|`Selector: '@' '(' SelectorOpt ')';`|11|9|9|9|9|9|9|9|0|10|0|7|0|9|158, 159|—|
|selector|`SelectorOpt: Options;`|10|8|8|8|0|0|8|8|0|10|0|0|0|9|158, 159|—|
|selector|`SelectorOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|66|—|—|
|terms|`Terms: Term TermsList;`|17|15|15|15|15|15|15|15|0|20|0|13|0|3|43, 158|—|
|terms|`TermsList: TermsList 'TERM_COMMA' Term;`|3|3|3|3|0|0|3|3|0|3|0|0|0|64|—|—|
|terms|`TermsList: ;`|17|15|15|15|0|0|15|15|0|0|0|0|0|3|43, 158|—|
|options|`Options: ChoiceOption OptionsList;`|10|8|8|8|8|8|8|8|0|10|0|6|0|9|158, 159|—|
|options|`OptionsList: OptionsList ',' ChoiceOption;`|8|7|7|7|0|0|7|7|0|5|0|0|0|9|158|—|
|options|`OptionsList: ;`|10|8|8|8|0|0|8|8|0|0|0|0|0|9|158, 159|—|
|option|`ChoiceOption: ChoiceOptionOpt ChoiceOptionGroup;`|6|6|6|6|6|6|6|6|0|4|0|6|0|9|—|—|
|option|`ChoiceOptionGroup: Expression;`|4|4|4|4|0|0|4|4|0|4|0|0|0|9|—|—|
|option|`ChoiceOptionGroup: 'STRING';`|1|1|1|1|0|0|1|1|0|0|0|0|0|117|—|—|
|option|`ChoiceOptionGroup: 'QUOTED_NAME';`|1|1|1|1|0|0|1|1|0|0|0|0|0|118|—|—|
|option|`ChoiceOption: 'order_by' '=' ChoiceOptionGroup0;`|10|8|8|8|8|8|8|8|0|6|0|6|0|9|158, 159|—|
|option|`ChoiceOptionGroup0: Terms;`|6|5|5|5|0|0|5|5|0|6|0|0|0|9|158|—|
|option|`ChoiceOptionGroup0: 'STRING';`|3|2|2|2|0|0|2|2|0|0|0|0|0|117|159|—|
|option|`ChoiceOptionGroup0: 'QUOTED_NAME';`|1|1|1|1|0|0|1|1|0|0|0|0|0|118|—|—|
|option|`ChoiceOption: 'limit' '=' '1';`|3|3|3|3|3|3|3|3|0|0|0|2|0|52|—|—|
|option|`ChoiceOptionOpt: 'condition' '=';`|4|4|4|4|0|0|4|4|0|0|0|0|0|65|—|—|
|option|`ChoiceOptionOpt: ;`|2|2|2|2|0|0|2|2|0|0|0|0|0|9|—|—|
|bundle|`Bundle: Path BundleOpt BundleName '(' Item BundleList ')';`|26|24|24|24|24|24|24|24|0|52|0|10|0|4|35, 58|—|
|bundle|`BundleList: BundleList ',' Item;`|17|15|15|15|0|0|15|15|0|17|0|0|0|4|35, 58|—|
|bundle|`BundleList: ;`|26|24|24|24|0|0|24|24|0|0|0|0|0|4|35, 58|—|
|bundle|`BundleOpt: Ordering;`|3|3|3|3|0|0|3|3|0|0|0|0|0|6|—|—|
|bundle|`BundleOpt: ;`|23|21|21|21|0|0|21|21|0|0|0|0|0|4|35, 58|—|
|bundle_name|`BundleName: '.aggregate';`|26|24|24|24|24|24|24|24|0|0|0|10|0|4|35, 58|—|
|ordering|`Ordering: '.order_by' '(' OrderingGroup ')';`|3|3|3|3|3|3|3|3|0|0|0|0|0|6|—|—|
|ordering|`OrderingGroup: 'STRING';`|2|2|2|2|2|2|2|2|0|0|0|0|0|6|—|—|
|ordering|`OrderingGroup: 'QUOTED_NAME';`|1|1|1|1|1|1|1|1|0|0|0|0|0|119|—|—|
|item|`Item: Measure;`|26|24|24|24|24|24|24|24|0|15|0|10|0|4|35, 58|—|
|item|`Item: Pivot;`|15|13|13|13|13|13|13|13|0|13|0|9|0|7|35, 58|—|
|measure|`Measure: 'count' '(' ')' MeasureOpt;`|17|15|15|15|15|15|15|15|0|0|0|10|0|4|35, 58|—|
|measure|`Measure: Numeric '(' Value MeasureList ')' MeasureOpt0;`|4|4|4|4|4|4|4|4|0|8|0|1|0|4|—|—|
|measure|`MeasureList: MeasureList ',' Value;`|1|1|1|1|0|0|1|1|0|1|0|0|0|15|—|—|
|measure|`MeasureList: ;`|4|4|4|4|0|0|4|4|0|0|0|0|0|4|—|—|
|measure|`Measure: 'join' '(' Expression ',' Expression MeasureOpt1 ')' MeasureOpt2;`|3|3|3|3|3|3|3|3|0|3|0|0|0|6|—|—|
|measure|`Measure: MeasureGroup '(' MeasureOpt3 ')' MeasureOpt4;`|3|3|3|3|3|3|3|3|0|4|0|0|0|16|—|—|
|measure|`MeasureGroup: 'to_json';`|2|2|2|2|0|0|2|2|0|0|0|0|0|16|—|—|
|measure|`MeasureGroup: 'to_xml';`|1|1|1|1|0|0|1|1|0|0|0|0|0|60|—|—|
|measure|`MeasureOpt4: Alias;`|2|2|2|2|0|0|2|2|0|0|0|0|0|60|—|—|
|measure|`MeasureOpt4: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|16|—|—|
|measure|`MeasureOpt3: Columns;`|2|2|2|2|0|0|2|2|0|4|0|0|0|16|—|—|
|measure|`MeasureOpt3: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|120|—|—|
|measure|`MeasureOpt2: Alias;`|2|2|2|2|0|0|2|2|0|0|0|0|0|6|—|—|
|measure|`MeasureOpt2: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|119|—|—|
|measure|`MeasureOpt1: ',' Expression;`|1|1|1|1|0|0|1|1|0|0|0|0|0|6|—|—|
|measure|`MeasureOpt1: ;`|2|2|2|2|0|0|2|2|0|0|0|0|0|75|—|—|
|measure|`MeasureOpt0: Alias;`|2|2|2|2|0|0|2|2|0|0|0|0|0|4|—|—|
|measure|`MeasureOpt0: ;`|2|2|2|2|0|0|2|2|0|0|0|0|0|15|—|—|
|measure|`MeasureOpt: Alias;`|12|11|11|11|0|0|11|11|0|0|0|0|0|4|58|—|
|measure|`MeasureOpt: ;`|5|4|4|4|0|0|4|4|0|0|0|0|0|121|35|—|
|value|`Value: Expression ValueOpt;`|4|4|4|4|4|4|4|4|0|8|0|1|0|4|—|—|
|value|`ValueOpt: Alias;`|1|1|1|1|0|0|1|1|0|0|0|0|0|15|—|—|
|value|`ValueOpt: ;`|3|3|3|3|0|0|3|3|0|0|0|0|0|4|—|—|
|pivot|`Pivot: 'pivot' '=' '(' Dimension ',' Domain ')';`|15|13|13|13|13|13|13|13|0|13|0|9|0|7|35, 58|—|
|dimension|`Dimension: Reference;`|8|6|6|6|6|6|6|6|0|6|0|3|0|50|35, 58|—|
|dimension|`Dimension: 'EXTRACT' '(' Part 'FROM' Reference ')';`|7|7|7|7|7|7|7|7|0|7|0|6|0|7|—|—|
|part|`Part: 'YEAR';`|2|2|2|2|2|2|2|2|0|0|0|1|0|7|—|—|
|part|`Part: 'MONTH';`|1|1|1|1|1|1|1|1|0|0|0|1|0|81|—|—|
|part|`Part: 'DAY';`|1|1|1|1|1|1|1|1|0|0|0|1|0|121|—|—|
|part|`Part: 'HOUR';`|1|1|1|1|1|1|1|1|0|0|0|1|0|122|—|—|
|part|`Part: 'MINUTE';`|1|1|1|1|1|1|1|1|0|0|0|1|0|123|—|—|
|part|`Part: 'SECOND';`|1|1|1|1|1|1|1|1|0|0|0|1|0|124|—|—|
|domain|`Domain: '[' DomainGroup ']';`|15|13|13|13|13|13|13|13|0|0|0|9|0|7|35, 58|—|
|domain|`DomainGroup: Integer ':' Integer;`|5|4|4|4|0|0|4|4|0|0|0|0|0|7|35|—|
|domain|`DomainGroup: Integers;`|7|7|7|7|0|0|7|7|0|0|0|0|0|56|—|—|
|domain|`DomainGroup: Labels;`|3|2|2|2|0|0|2|2|0|0|0|0|0|57|58|—|
|integers|`Integers: Integer IntegersList;`|7|7|7|7|7|7|7|7|0|0|0|6|0|56|—|—|
|integers|`IntegersList: IntegersList ',' Integer;`|7|7|7|7|0|0|7|7|0|0|0|0|0|56|—|—|
|integers|`IntegersList: ;`|7|7|7|7|0|0|7|7|0|0|0|0|0|56|—|—|
|integer|`Integer: IntegerOpt 'DIGITS';`|12|11|11|11|11|11|11|11|0|0|0|8|0|7|35|—|
|integer|`IntegerOpt: '-';`|1|1|1|1|0|0|1|1|0|0|0|0|0|59|—|—|
|integer|`IntegerOpt: ;`|12|11|11|11|0|0|11|11|0|0|0|0|0|7|35|—|
|labels|`Labels: 'LABEL' LabelsList;`|3|2|2|2|2|2|2|2|0|0|0|1|0|57|58|—|
|labels|`LabelsList: LabelsList ',' 'LABEL';`|3|2|2|2|0|0|2|2|0|0|0|0|0|57|58|—|
|labels|`LabelsList: ;`|3|2|2|2|0|0|2|2|0|0|0|0|0|57|58|—|
|filter|`Filter: '#IN_RANGE' '(' Bound ',' Bound ',' Bound ')';`|2|2|2|2|2|2|2|2|0|2|0|0|0|19|—|—|
|filter|`Filter: '#PERIOD' '(' Simple ',' FilterOpt 'WORD' ')';`|2|2|2|2|2|2|2|2|0|1|0|0|0|20|—|—|
|filter|`FilterOpt: ':';`|1|1|1|1|0|0|1|1|0|0|0|0|0|20|—|—|
|filter|`FilterOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|127|—|—|
|simple|`Simple: Reference;`|5|5|5|5|5|5|5|5|0|5|0|0|0|11|—|—|
|simple|`Simple: 'WORD';`|1|1|1|1|1|1|1|1|0|0|1|0|0|127|—|—|
|bound|`Bound: Simple;`|2|2|2|2|2|2|2|2|0|2|0|0|0|19|—|—|
|bound|`Bound: Parameter;`|2|2|2|2|2|2|2|2|0|0|0|0|0|19|—|—|
|bag|`Bag: BagGroup '(' Simple ')' BagOpt;`|2|2|2|2|2|2|2|2|0|2|0|0|0|11|—|—|
|bag|`BagGroup: '#BAG';`|1|1|1|1|0|0|1|1|0|0|0|0|0|11|—|—|
|bag|`BagGroup: '#BAGCOLS';`|1|1|1|1|0|0|1|1|0|0|0|0|0|70|—|—|
|bag|`BagOpt: 'AS' 'WORD';`|1|1|1|1|0|0|1|1|0|0|0|0|0|11|—|—|
|bag|`BagOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|70|—|—|
|environment|`Environment: '#ENV(' 'ENV_KEY' EnvironmentOpt ')';`|2|2|2|2|2|2|2|2|0|0|0|0|0|29|—|—|
|environment|`EnvironmentOpt: ',' 'ENV_KEY';`|1|1|1|1|0|0|1|1|0|0|0|0|0|29|—|—|
|environment|`EnvironmentOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|125|—|—|
|template|`Template: '#TEMPLATE' '(' 'STRING' TemplateList ')';`|1|1|1|1|1|1|1|1|0|1|0|0|0|27|—|—|
|template|`TemplateList: TemplateList ',' Expression 'AS' 'WORD';`|1|1|1|1|0|0|1|1|0|1|0|0|0|27|—|—|
|template|`TemplateList: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|27|—|—|
|search|`Search: '#TSQUERY' SearchOpt '(' Reference ',' Input SearchOpt0 ')';`|2|2|2|2|2|2|2|2|0|3|0|0|0|21|—|—|
|search|`Search: '#VECQUERY' SearchOpt1 '(' Reference ',' Input ')';`|2|2|2|2|2|2|2|2|0|3|0|0|0|22|—|—|
|search|`SearchOpt1: Channel;`|1|1|1|1|0|0|1|1|0|0|0|0|0|129|—|—|
|search|`SearchOpt1: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|22|—|—|
|search|`SearchOpt0: ',' Input;`|1|1|1|1|0|0|1|1|0|0|0|0|0|21|—|—|
|search|`SearchOpt0: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|128|—|—|
|search|`SearchOpt: Channel;`|1|1|1|1|0|0|1|1|0|0|0|0|0|21|—|—|
|search|`SearchOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|128|—|—|
|input|`Input: Reference;`|2|2|2|2|2|2|2|2|0|2|0|0|0|128|—|—|
|input|`Input: Parameter;`|2|2|2|2|2|2|2|2|0|0|0|0|0|21|—|—|
|channel|`Channel: '_' 'WORD';`|9|9|8|8|9|8|8|8|0|0|0|0|0|12|—|72|
|score|`Score: '#VECRANK' ScoreOpt;`|2|2|2|2|2|2|2|2|0|0|0|0|0|14|—|—|
|score|`Score: '#TSRANK' ScoreOpt0 ScoreOpt1;`|5|5|5|5|5|5|5|5|0|0|0|0|0|12|—|—|
|score|`Score: '#TSHEADLINE' ScoreOpt2 '(' Reference ScoreOpt3 ')';`|4|4|3|3|4|3|3|3|0|3|0|0|0|13|—|72|
|score|`ScoreOpt3: ',' 'STRING';`|2|2|1|1|0|0|1|1|0|0|0|0|0|72|—|72|
|score|`ScoreOpt3: ;`|2|2|2|2|0|0|2|2|0|0|0|0|0|13|—|—|
|score|`ScoreOpt2: Channel;`|3|3|2|2|0|0|2|2|0|0|0|0|0|13|—|72|
|score|`ScoreOpt2: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|132|—|—|
|score|`ScoreOpt1: '(' ScoreOpt4 ')';`|4|4|4|4|0|0|4|4|0|0|0|0|0|12|—|—|
|score|`ScoreOpt4: RankArgs;`|3|3|3|3|0|0|3|3|0|0|0|0|0|12|—|—|
|score|`ScoreOpt4: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|131|—|—|
|score|`ScoreOpt1: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|130|—|—|
|score|`ScoreOpt0: Channel;`|3|3|3|3|0|0|3|3|0|0|0|0|0|12|—|—|
|score|`ScoreOpt0: ;`|2|2|2|2|0|0|2|2|0|0|0|0|0|130|—|—|
|score|`ScoreOpt: Channel;`|1|1|1|1|0|0|1|1|0|0|0|0|0|134|—|—|
|score|`ScoreOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|14|—|—|
|rank_args|`RankArgs: 'DIGITS';`|1|1|1|1|1|1|1|1|0|0|0|0|0|71|—|—|
|rank_args|`RankArgs: Weights RankArgsOpt;`|2|2|2|2|2|2|2|2|0|0|0|0|0|12|—|—|
|rank_args|`RankArgsOpt: ',' 'DIGITS';`|1|1|1|1|0|0|1|1|0|0|0|0|0|12|—|—|
|rank_args|`RankArgsOpt: ;`|1|1|1|1|0|0|1|1|0|0|0|0|0|133|—|—|
|weights|`Weights: '[' 'NUMBER' ',' 'NUMBER' ',' 'NUMBER' ',' 'NUMBER' ']';`|2|2|2|2|2|2|2|2|0|0|0|0|0|12|—|—|

## Prove senza piano o con errore PostgreSQL

|Caso|Clausola|Gruppo|Esito|
|---|---|---|---|
|31|columns|invalid|exists accepts at most one condition · anche Python rifiuta|
|32|columns|invalid|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|33|columns|invalid|Selection requires a result field · anche Python rifiuta|
|34|columns|invalid|aggregate: only count() without arguments is supported · anche Python rifiuta|
|35|columns|semantic|Invalid or oversized pivot range · anche Python rifiuta|
|36|columns|invalid|.aggr() is not a relation operation: many_aggr is not available in this release · anche Python rifiuta|
|37|columns|invalid|order_by must be followed by aggregate() · anche Python rifiuta|
|38|formula|broken|syntax error at or near "*"|
|39|where|broken|syntax error at or near ")"|
|42|columns|shadow|@invoices: a path through the many relation @invoices is not available in this release · anche Python rifiuta|
|43|columns|shadow|Relation @a not found · anche Python rifiuta|
|46|columns|probe|.aggr() is not a relation operation: many_aggr is not available in this release · anche Python rifiuta|
|47|columns|probe|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|48|columns|probe|query: A relation aggregate with a computed argument requires an explicit AS alias · anche Python rifiuta|
|49|columns|probe|query: A relation aggregate with a computed argument requires an explicit AS alias · anche Python rifiuta|
|53|columns|probe|query: A relation aggregate with a computed argument requires an explicit AS alias · anche Python rifiuta|
|58|columns|extended|Invalid pivot dimension, domain or measures · anche Python rifiuta|
|72|columns|extended|MinWords must be less than MaxWords|
|94|columns|reject|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|95|columns|reject|.aggr() is not a relation operation: many_aggr is not available in this release · anche Python rifiuta|
|96|columns|reject|Selection requires one or more field expressions · anche Python rifiuta|
|97|columns|reject|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|98|columns|reject|query: wrong level: missing :) · anche Python rifiuta|
|99|columns|reject|unsupported query expression "@invoices.@max($qty)." · anche Python rifiuta|
|100|columns|reject|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|101|columns|reject|sum() requires one scalar expression · anche Python rifiuta|
|102|columns|reject|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|138|where|invalid|query: Parol where: Syntax error(s) · anche Python rifiuta|
|139|where|invalid|query: Parol where: Syntax error(s) · anche Python rifiuta|
|140|where|invalid|macro #TSQUERY is not available in this release with a single argument · anche Python rifiuta|
|141|where|invalid|query: Parol where: Syntax error(s) · anche Python rifiuta|
|142|columns|invalid|query: Expected four full-text weights · anche Python rifiuta|
|143|columns|invalid|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|144|columns|invalid|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|145|formula|invalid|query: Parol formula: Syntax error(s) · anche Python rifiuta|
|146|formula|invalid|query: #TEMPLATE: the first argument must be a quoted template · anche Python rifiuta|
|147|columns|invalid|query: Parol columns: Syntax error(s) · anche Python rifiuta|
|148|columns|invalid|sum requires an expression · anche Python rifiuta|
|149|columns|invalid|Invalid pivot dimension, domain or measures · anche Python rifiuta|
|150|order_by|invalid|query: Parol order_by: Syntax error(s) · Python compila, PostgreSQL 42601|
|151|group_by|invalid|query: Parol group_by: Syntax error(s) · Python compila, PostgreSQL 42601|
|152|having|invalid|query: Parol having: Syntax error(s) · anche Python rifiuta|
|158|columns|semantic|Invalid or repeated @() option: order_by · anche Python rifiuta|
|159|columns|semantic|Invalid or repeated row selection option · anche Python rifiuta|

### Macro e formule

I controlli verificano valori e nomi prima della conversione applicativa delle Bag, date generate con e senza prefisso del parametro, valore di riserva dell’ambiente e sottoquery correlata. Gli eventi del nodo figlio sono richiesti per gli Atom nelle formule e nei filtri.

|Alternativa|Casi PostgreSQL|Motori con prova|
|---|---|---|
|Atom: Template;|template|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Environment;|env|postgres, sqlite, duckdb, mysql, mssql|
|Atom: NamedQuery;|named|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Filter;|day, bare, range|postgres, sqlite, duckdb, mysql, mssql|
|FilterOpt: ':';|day, range|postgres, sqlite, duckdb, mysql, mssql|
|FilterOpt: ;|bare|postgres, sqlite, duckdb, mysql, mssql|
|BagGroup: '#BAG';|bag, bag_alias|postgres, sqlite, duckdb, mysql, mssql|
|BagGroup: '#BAGCOLS';|flatten, flatten_alias|postgres, sqlite, duckdb, mysql, mssql|
|BagOpt: 'AS' 'WORD';|bag_alias, flatten_alias|postgres, sqlite, duckdb, mysql, mssql|
|BagOpt: ;|bag, flatten|postgres, sqlite, duckdb, mysql, mssql|
|EnvironmentOpt: ',' 'ENV_KEY';|env|postgres, sqlite, duckdb, mysql, mssql|
|EnvironmentOpt: ;|env|postgres, sqlite, duckdb, mysql, mssql|
|TemplateList: TemplateList ',' Expression 'AS' 'WORD';|template|postgres, sqlite, duckdb, mysql, mssql|
|TemplateList: ;|template|postgres, sqlite, duckdb, mysql, mssql|

### Selettori ed espressioni nelle proiezioni

Ogni caso confronta modello originale e preparato, metadati, ingressi, valori attesi e risultati Python. Le 18 combinazioni di condizione e ordine alternano testo diretto, apici singoli e doppi e due direzioni di spareggio. Le espressioni delle proiezioni hanno evidenza nella clausola originale. La lista vuota di argomenti della funzione SQL ROW_NUMBER è una verifica strutturale. SQL_TOKEN non contribuisce ai conteggi.

|Alternativa|Casi PostgreSQL|Motori con prova|
|---|---|---|
|ColumnsList: ColumnsList ',' Projection;|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|ColumnsList: ;|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, single, alias, quoted, escaped, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|ProjectionOpt: Alias;|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, alias, quoted, escaped, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|ProjectionOpt: ;|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, single, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|AliasGroup: 'WORD';|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, alias, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|AliasGroup: 'QUOTED_NAME';|quoted, escaped|postgres, sqlite, duckdb, mysql, mssql|
|Expression: Atom ExpressionList;|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, single, alias, quoted, escaped, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|ExpressionList: ExpressionList Atom;|owner, peer, filtered, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|ExpressionList: ;|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, single, alias, quoted, escaped, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Reference;|first, limit, back, maximum, minimum, early, late, exists, owner, peer, filtered, all, present, unique, nested, calculated, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17, single, alias, quoted, escaped, brackets, precedence, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Parameter;|filtered, positional, named, mix0, mix1, mix2, mix3, mix4, mix5|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Owner;|owner, peer|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Exists;|exists, owner, peer, filtered|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Scalar;|all, present, unique, nested, calculated|postgres, sqlite, duckdb, mysql, mssql|
|Atom: Choice;|first, limit, back, maximum, minimum, early, late, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17|postgres, sqlite, duckdb, mysql, mssql|
|Atom: '(' AtomOpt ')';|nested, calculated, brackets, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|AtomOpt: Arguments;|nested, calculated, brackets, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|AtomOpt: ;|window|postgres, sqlite, duckdb, mysql, mssql|
|Arguments: Expression ArgumentsList;|nested, calculated, brackets, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|ArgumentsList: ArgumentsList ',' Expression;|nested, arguments|postgres, sqlite, duckdb, mysql, mssql|
|ArgumentsList: ;|nested, calculated, brackets, arguments, window|postgres, sqlite, duckdb, mysql, mssql|
|OwnerGroup: 'WORD';|owner|postgres, sqlite, duckdb, mysql, mssql|
|OwnerGroup: Related;|peer|postgres, sqlite, duckdb, mysql, mssql|
|ExistsOpt: Expression;|owner, peer, filtered|postgres, sqlite, duckdb, mysql, mssql|
|ExistsOpt: ;|exists|postgres, sqlite, duckdb, mysql, mssql|
|ScalarCallOpt: Operand;|present, unique|postgres, sqlite, duckdb, mysql, mssql|
|ScalarCallOpt: ;|all|postgres, sqlite, duckdb, mysql, mssql|
|OperandOpt: 'DISTINCT';|unique|postgres, sqlite, duckdb, mysql, mssql|
|OperandOpt: ;|present, nested, calculated|postgres, sqlite, duckdb, mysql, mssql|
|SelectorOpt: Options;|limit, back, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17|postgres, sqlite, duckdb, mysql, mssql|
|SelectorOpt: ;|first|postgres, sqlite, duckdb, mysql, mssql|
|TermsList: TermsList 'TERM_COMMA' Term;|early, late, mix0, mix1, mix6, mix7, mix12, mix13|postgres, sqlite, duckdb, mysql, mssql|
|TermsList: ;|back, maximum, minimum, early, late, mix0, mix1, mix6, mix7, mix12, mix13|postgres, sqlite, duckdb, mysql, mssql|
|OptionsList: OptionsList ',' ChoiceOption;|mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17|postgres, sqlite, duckdb, mysql, mssql|
|OptionsList: ;|limit, back, positional, named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionGroup: Expression;|positional, named, mix0, mix1, mix2, mix3, mix4, mix5|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionGroup: 'STRING';|mix6, mix7, mix8, mix9, mix10, mix11|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionGroup: 'QUOTED_NAME';|mix12, mix13, mix14, mix15, mix16, mix17|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionGroup0: Terms;|back, mix0, mix1, mix6, mix7, mix12, mix13|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionGroup0: 'STRING';|mix2, mix3, mix8, mix9, mix14, mix15|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionGroup0: 'QUOTED_NAME';|mix4, mix5, mix10, mix11, mix16, mix17|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionOpt: 'condition' '=';|named, mix0, mix1, mix2, mix3, mix4, mix5, mix6, mix7, mix8, mix9, mix10, mix11, mix12, mix13, mix14, mix15, mix16, mix17|postgres, sqlite, duckdb, mysql, mssql|
|ChoiceOptionOpt: ;|positional|postgres, sqlite, duckdb, mysql, mssql|

### Misure, formati e domini pivot

I casi richiedono risultati attesi e parità con Python. I casi con divergenze sui nomi e i rifiuti del dialetto restano nel registro bundle_variants senza contribuire alle celle. Le prove verificano anche valori NULL, stringhe vuote, ordine e caratteri speciali nel contenuto di JSON e XML.

|Alternativa|Casi PostgreSQL|Motori con prova|
|---|---|---|
|BundleList: BundleList ',' Item;|multiple, interval, signed, singleton, labels, label|postgres, sqlite, duckdb, mysql, mssql|
|BundleList: ;|count, named_count, numeric, named_numeric, values, multiple, interval, signed, singleton, labels, label, join, replace, reverse, json, json_all, xml, xml_all|postgres, sqlite, duckdb, mysql, mssql|
|BundleOpt: Ordering;|join, replace, reverse, json, json_all, xml, xml_all|postgres, sqlite, duckdb|
|BundleOpt: ;|count, named_count, numeric, named_numeric, values, multiple, interval, signed, singleton, labels, label|postgres, sqlite, duckdb, mysql, mssql|
|MeasureList: MeasureList ',' Value;|values|postgres, sqlite, duckdb, mysql, mssql|
|MeasureList: ;|numeric, named_numeric, values, multiple|postgres, sqlite, duckdb, mysql, mssql|
|MeasureGroup: 'to_json';|json, json_all|postgres, sqlite, duckdb|
|MeasureGroup: 'to_xml';|xml, xml_all|postgres|
|MeasureOpt4: Alias;|json, xml|postgres, sqlite, duckdb|
|MeasureOpt4: ;|json_all, xml_all|postgres, sqlite, duckdb|
|MeasureOpt3: Columns;|json, xml|postgres, sqlite, duckdb|
|MeasureOpt3: ;|json_all, xml_all|postgres, sqlite, duckdb|
|MeasureOpt2: Alias;|replace, reverse|postgres, sqlite, duckdb|
|MeasureOpt2: ;|join|postgres, sqlite, duckdb|
|MeasureOpt1: ',' Expression;|replace, reverse|postgres, sqlite, duckdb|
|MeasureOpt1: ;|join|postgres, sqlite, duckdb|
|MeasureOpt0: Alias;|named_numeric, multiple|postgres, sqlite, duckdb, mysql, mssql|
|MeasureOpt0: ;|numeric, values|postgres, sqlite, duckdb, mysql, mssql|
|MeasureOpt: Alias;|named_count, multiple, interval, signed, singleton, labels, label|postgres, sqlite, duckdb, mysql, mssql|
|MeasureOpt: ;|count|postgres, sqlite, duckdb, mysql, mssql|
|ValueOpt: Alias;|values|postgres, sqlite, duckdb, mysql, mssql|
|ValueOpt: ;|numeric, named_numeric, multiple|postgres, sqlite, duckdb, mysql, mssql|
|DomainGroup: Integer ':' Integer;|interval|postgres, sqlite, duckdb, mysql, mssql|
|DomainGroup: Integers;|signed, singleton|postgres, sqlite, duckdb, mysql, mssql|
|DomainGroup: Labels;|labels, label|postgres, sqlite, duckdb, mysql, mssql|
|IntegersList: IntegersList ',' Integer;|signed|postgres, sqlite, duckdb, mysql, mssql|
|IntegersList: ;|signed, singleton|postgres, sqlite, duckdb, mysql, mssql|
|IntegerOpt: '-';|interval, signed|postgres, sqlite, duckdb, mysql, mssql|
|IntegerOpt: ;|interval, signed, singleton|postgres, sqlite, duckdb, mysql, mssql|
|LabelsList: LabelsList ',' 'LABEL';|labels|postgres, sqlite, duckdb, mysql, mssql|
|LabelsList: ;|labels, label|postgres, sqlite, duckdb, mysql, mssql|

### Effetti delle liste di raggruppamento e ordinamento

I casi verificano risultati attesi e parità con Python con modello originale e preparato. La seconda e terza chiave dividono i gruppi o invertono gli spareggi. Due gruppi diversi producono righe identiche con somma NULL. I dettagli per motore sono in list_variants.

|Alternativa|Casi PostgreSQL|Motori con prova|
|---|---|---|
|GroupByList: GroupByList ',' Expression;|part, reverse_part, amount, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|
|GroupByList: ;|bucket, part, reverse_part, amount, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|
|OrderByList: OrderByList ',' Sort;|part, reverse_part, amount, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|
|OrderByList: ;|bucket, part, reverse_part, amount, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|
|SortOpt: 'NULLS' SortOptGroup;|first, last|postgres, sqlite, duckdb|
|SortOptGroup: 'FIRST';|first|postgres, sqlite, duckdb|
|SortOptGroup: 'LAST';|last|postgres, sqlite, duckdb|
|SortOpt: ;|bucket, part, reverse_part, amount, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|
|TermOpt: TermOptGroup;|reverse_part, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|
|TermOptGroup: 'ASC';|reverse_part|postgres, sqlite, duckdb, mysql, mssql|
|TermOptGroup: 'DESC';|reverse_part, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|
|TermOpt: ;|bucket, part, amount, reverse_amount, first, last|postgres, sqlite, duckdb, mysql, mssql|

### Opzioni della ricerca PostgreSQL

Ciascun caso richiede visita e interpretazione del nodo contenitore, parità con Python e controllo dei risultati attesi nei due modelli. Il riuso dello stesso piano con parametri diversi verifica lingua e scambio dei canali. Queste prove aggiuntive restano separate dai conteggi di azione diretta.

|Alternativa|Casi eseguiti|
|---|---|
|Atom: Search;|base, empty, default, raw, weights, scaled, weighted_raw, simple, english, headline, custom, channels, vectors|
|Atom: Score;|base, empty, default, raw, weights, scaled, weighted_raw, simple, english, headline, custom, channels, vectors|
|SearchOpt1: Channel;|vectors|
|SearchOpt1: ;|vectors|
|SearchOpt0: ',' Input;|english|
|SearchOpt0: ;|base, empty, default, raw, weights, scaled, weighted_raw, simple, headline, custom, channels|
|SearchOpt: Channel;|channels|
|SearchOpt: ;|base, empty, default, raw, weights, scaled, weighted_raw, simple, english, headline, custom, channels|
|ScoreOpt3: ',' 'STRING';|custom|
|ScoreOpt3: ;|headline, channels|
|ScoreOpt2: Channel;|channels|
|ScoreOpt2: ;|headline, custom, channels|
|ScoreOpt1: '(' ScoreOpt4 ')';|empty, default, raw, weights, scaled, weighted_raw|
|ScoreOpt4: RankArgs;|default, raw, weights, scaled, weighted_raw|
|ScoreOpt4: ;|empty|
|ScoreOpt1: ;|base, simple, english, channels|
|ScoreOpt0: Channel;|channels|
|ScoreOpt0: ;|base, empty, default, raw, weights, scaled, weighted_raw, simple, english, channels|
|ScoreOpt: Channel;|vectors|
|ScoreOpt: ;|vectors|
|RankArgsOpt: ',' 'DIGITS';|scaled, weighted_raw|
|RankArgsOpt: ;|weights|

### Verifiche strutturali aggiuntive

Per undici alternative Atom si controlla l’azione diretta del figlio univoco nella stessa sequenza di riduzioni. Per Atom con parametro si confrontano il nome nell’espressione, l’ingresso dichiarato, il valore associato e il segnaposto nel SQL. Per le liste si confronta il numero degli elementi della grammatica con quello degli elementi nel SQL eseguito. Questi controlli strutturali restano distinti dalle azioni semantiche dirette.

|Alternativa|Caso e controllo|
|---|---|
|`GroupByList: GroupByList ',' Expression;`|26 · GROUP BY × 2|
|`GroupByList: ;`|26 · GROUP BY × 2|
|`OrderByList: OrderByList ',' Sort;`|24 · ORDER BY × 2, 83 · ORDER BY × 2, 157 · ORDER BY × 3|
|`OrderByList: ;`|24 · ORDER BY × 2, 83 · ORDER BY × 2, 157 · ORDER BY × 3|
|`Atom: Reference;`|23 · Reference, 25 · Reference, 27 · Reference, 40 · Reference, 51 · Reference, 55 · Reference, 87 · Reference, 90 · Reference, 92 · Reference, 126 · Reference, 153 · Reference|
|`Atom: Parameter;`|1 · :minimum, 5 · :minimum, 9 · :minimum, 18 · :minimum, 25 · :min, 44 · :minimum, 88 · :prefix, 112 · :minimum, 113 · :minimum|
|`Atom: Owner;`|23 · Owner, 126 · Owner|
|`Atom: Exists;`|1 · Exists, 5 · Exists, 18 · Exists, 44 · Exists, 69 · Exists, 112 · Exists|
|`Atom: Scalar;`|2 · Scalar, 24 · Scalar, 41 · Scalar, 45 · Scalar, 61 · Scalar, 63 · Scalar, 78 · Scalar, 91 · Scalar, 103 · Scalar, 104 · Scalar, 107 · Scalar, 114 · Scalar, 136 · Scalar|
|`Atom: Choice;`|3 · Choice, 9 · Choice, 52 · Choice, 64 · Choice, 65 · Choice, 66 · Choice, 67 · Choice, 68 · Choice, 77 · Choice, 109 · Choice, 113 · Choice, 114 · Choice, 117 · Choice, 118 · Choice, 154 · Choice, 155 · Choice, 156 · Choice|
|`Atom: Template;`|27 · Template|
|`Atom: Environment;`|29 · Environment, 125 · Environment|
|`Atom: NamedQuery;`|28 · NamedQuery|
|`Atom: Filter;`|19 · Filter, 20 · Filter, 82 · Filter, 127 · Filter|
|`Atom: Search;`|21 · Search, 22 · Search, 128 · Search, 129 · Search|
|`Atom: Score;`|12 · Score, 13 · Score, 14 · Score, 71 · Score, 115 · Score, 130 · Score, 131 · Score, 132 · Score, 133 · Score, 134 · Score|

## Effetti osservati su PostgreSQL

Venti query confrontate con Python e con risultati attesi indipendenti. Ogni coppia cambia le righe o il loro ordine. I dieci rami restano strutturali e non aumentano il conteggio delle azioni dirette.

Per ogni coppia un terzo caso con riferimento inesistente conserva le stesse riduzioni del primo. Entrambi i compilatori lo rifiutano prima del database. Per TSQUERY la diagnosi indica la macro, senza il nome del campo.

|Alternativa|Prima espressione|Seconda espressione|Risultati|Negativo respinto|
|---|---|---|---|---|
|`GroupByList: ;`|`$category`|`$id`|`[2, 2]` → `[1, 1, 1, 1]`|`$missing_probe_field`|
|`GroupByList: GroupByList ',' Expression;`|`$category, $owner`|`$category, $id`|`[1, 1, 2]` → `[1, 1, 1, 1]`|`$category, $missing_probe_field`|
|`OrderByList: ;`|`$id ASC`|`$id DESC`|`[1, 2, 3, 4]` → `[4, 3, 2, 1]`|`$missing_probe_field ASC`|
|`OrderByList: OrderByList ',' Sort;`|`$category, $id ASC`|`$category, $id DESC`|`[1, 2, 3, 4]` → `[2, 1, 4, 3]`|`$category, $missing_probe_field ASC`|
|`Atom: Owner;`|`$customer_id=#THIS.id`|`$customer_id=#THIS.owner`|`[0, 1, 1, 2]` → `[1, 2, 2, 2]`|`$customer_id=#THIS.missing_probe_field`|
|`Atom: Template;`|`#TEMPLATE('${n}', $name AS n)`|`#TEMPLATE('${n}', $code AS n)`|`['A', 'B', 'C', 'D']` → `['W', 'X', 'Y', 'Z']`|`#TEMPLATE('${n}', $missing_probe_field AS n)`|
|`Atom: Environment;`|`#ENV(region)`|`#ENV(fallback)`|`['IT', 'IT', 'IT', 'IT']` → `['FR', 'FR', 'FR', 'FR']`|`#ENV(missing_probe_field)`|
|`Atom: NamedQuery;`|`COALESCE(#amount,0)`|`COALESCE($amount,0)`|`['0', '5', '7', '9']` → `['10', '20', '30', '40']`|`COALESCE(#missing_probe_field,0)`|
|`Atom: Filter;`|`#IN_RANGE($id,:low,:high)`|`#IN_RANGE($total,:low,:high)`|`[1, 2, 3, 4]` → `[2, 3]`|`#IN_RANGE($missing_probe_field,:low,:high)`|
|`Atom: Search;`|`#TSQUERY($title_tsv,:q,:lang)`|`#TSQUERY($title_tsv,$text,:lang)`|`[1, 3]` → `[2, 3]`|`#TSQUERY($missing_probe_field,:q,:lang)`|

### Risultati delle varianti strutturali sugli altri motori

Ogni cella indica due letture confrontate con Python e un rifiuto con la stessa struttura sintattica. TSQUERY richiede PostgreSQL. Su SQL Server la coppia TEMPLATE include un prefisso letterale.

|Alternativa|sqlite|duckdb|mysql|mssql|
|---|---|---|---|---|
|`GroupByList: ;`|`[2, 2]` → `[1, 1, 1, 1]`, negativo respinto|`[2, 2]` → `[1, 1, 1, 1]`, negativo respinto|`[2, 2]` → `[1, 1, 1, 1]`, negativo respinto|`[2, 2]` → `[1, 1, 1, 1]`, negativo respinto|
|`GroupByList: GroupByList ',' Expression;`|`[1, 1, 2]` → `[1, 1, 1, 1]`, negativo respinto|`[1, 1, 2]` → `[1, 1, 1, 1]`, negativo respinto|`[1, 1, 2]` → `[1, 1, 1, 1]`, negativo respinto|`[1, 1, 2]` → `[1, 1, 1, 1]`, negativo respinto|
|`OrderByList: ;`|`[1, 2, 3, 4]` → `[4, 3, 2, 1]`, negativo respinto|`[1, 2, 3, 4]` → `[4, 3, 2, 1]`, negativo respinto|`[1, 2, 3, 4]` → `[4, 3, 2, 1]`, negativo respinto|`[1, 2, 3, 4]` → `[4, 3, 2, 1]`, negativo respinto|
|`OrderByList: OrderByList ',' Sort;`|`[1, 2, 3, 4]` → `[2, 1, 4, 3]`, negativo respinto|`[1, 2, 3, 4]` → `[2, 1, 4, 3]`, negativo respinto|`[1, 2, 3, 4]` → `[2, 1, 4, 3]`, negativo respinto|`[1, 2, 3, 4]` → `[2, 1, 4, 3]`, negativo respinto|
|`Atom: Owner;`|`[0, 1, 1, 2]` → `[1, 2, 2, 2]`, negativo respinto|`[0, 1, 1, 2]` → `[1, 2, 2, 2]`, negativo respinto|`[0, 1, 1, 2]` → `[1, 2, 2, 2]`, negativo respinto|`[0, 1, 1, 2]` → `[1, 2, 2, 2]`, negativo respinto|
|`Atom: Template;`|`['A', 'B', 'C', 'D']` → `['W', 'X', 'Y', 'Z']`, negativo respinto|`['A', 'B', 'C', 'D']` → `['W', 'X', 'Y', 'Z']`, negativo respinto|`['A', 'B', 'C', 'D']` → `['W', 'X', 'Y', 'Z']`, negativo respinto|`['key-A', 'key-B', 'key-C', 'key-D']` → `['key-W', 'key-X', 'key-Y', 'key-Z']`, negativo respinto|
|`Atom: Environment;`|`['IT', 'IT', 'IT', 'IT']` → `['FR', 'FR', 'FR', 'FR']`, negativo respinto|`['IT', 'IT', 'IT', 'IT']` → `['FR', 'FR', 'FR', 'FR']`, negativo respinto|`['IT', 'IT', 'IT', 'IT']` → `['FR', 'FR', 'FR', 'FR']`, negativo respinto|`['IT', 'IT', 'IT', 'IT']` → `['FR', 'FR', 'FR', 'FR']`, negativo respinto|
|`Atom: NamedQuery;`|`[0, 5, 7, 9]` → `[10, 20, 30, 40]`, negativo respinto|`[0, 5, 7, 9]` → `[10, 20, 30, 40]`, negativo respinto|`['0', '5', '7', '9']` → `[10, 20, 30, 40]`, negativo respinto|`[0, 5, 7, 9]` → `[10, 20, 30, 40]`, negativo respinto|
|`Atom: Filter;`|`[1, 2, 3, 4]` → `[2, 3]`, negativo respinto|`[1, 2, 3, 4]` → `[2, 3]`, negativo respinto|`[1, 2, 3, 4]` → `[2, 3]`, negativo respinto|`[1, 2, 3, 4]` → `[2, 3]`, negativo respinto|
|`Atom: Search;`|Non applicabile|Non applicabile|Non applicabile|Non applicabile|

SQL Server, TEMPLATE senza prefisso. Due letture Rust verificate separatamente, 2 errori 189 del riferimento Python.

## Altri dialetti

Ogni cella indica i casi compilati / eseguiti da Rust / concordi con Python / concordi con azione diretta. Serve la stessa riduzione con un evento semantico diretto o contenitore. Per l’esecuzione servono risultati in tutte e tre le configurazioni, anche quando il riferimento fallisce. La sola compilazione contribuisce solo al primo conteggio. Le righe prive di ordine esplicito sono confrontate come multinsiemi. SQLite non fornisce OID nel cursore. Le macro di ricerca PostgreSQL sono escluse dagli altri dialetti.

|Produzione|Alternativa|sqlite|duckdb|mysql|mssql|
|---|---|---:|---:|---:|---:|
|columns|`Columns: Projection ColumnsList;`|79/77/77/77|79/79/79/79|74/73/72/72|74/72/69/69|
|columns|`ColumnsList: ColumnsList ',' Projection;`|9/9/9/0|9/9/9/0|8/8/7/0|8/8/7/0|
|columns|`ColumnsList: ;`|79/77/77/0|79/79/79/0|74/73/72/0|74/72/69/0|
|projection|`Projection: '*';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|projection|`Projection: Bundle;`|23/23/23/23|23/23/23/23|18/18/18/18|18/18/18/18|
|projection|`Projection: Bag;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|projection|`Projection: Expression ProjectionOpt;`|55/53/53/52|55/55/55/54|54/53/52/52|54/52/49/49|
|projection|`ProjectionOpt: Alias;`|35/33/33/0|35/35/35/0|34/33/32/0|34/32/29/0|
|projection|`ProjectionOpt: ;`|24/24/24/0|24/24/24/0|23/23/22/0|23/23/22/0|
|alias|`Alias: 'AS' AliasGroup;`|50/48/48/32|50/50/50/34|46/45/44/32|46/44/41/29|
|alias|`AliasGroup: 'WORD';`|49/47/47/0|49/49/49/0|45/44/43/0|45/43/40/0|
|alias|`AliasGroup: 'QUOTED_NAME';`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|where|`Where: Expression;`|11/10/10/10|11/10/10/10|11/10/10/10|11/10/10/10|
|having|`Having: Expression;`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|group_by|`GroupBy: Expression GroupByList;`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|group_by|`GroupByList: GroupByList ',' Expression;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|group_by|`GroupByList: ;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|order_by|`OrderBy: Sort OrderByList;`|3/3/3/3|3/3/3/3|3/3/1/1|3/3/1/1|
|order_by|`OrderByList: OrderByList ',' Sort;`|3/3/3/0|3/3/3/0|3/3/1/0|3/3/1/0|
|order_by|`OrderByList: ;`|3/3/3/0|3/3/3/0|3/3/1/0|3/3/1/0|
|sort|`Sort: Term SortOpt;`|3/3/3/3|3/3/3/3|3/3/1/1|3/3/1/1|
|sort|`SortOpt: 'NULLS' SortOptGroup;`|2/2/2/0|2/2/2/0|2/2/0/0|2/2/0/0|
|sort|`SortOptGroup: 'FIRST';`|1/1/1/0|1/1/1/0|1/1/0/0|1/1/0/0|
|sort|`SortOptGroup: 'LAST';`|1/1/1/0|1/1/1/0|1/1/0/0|1/1/0/0|
|sort|`SortOpt: ;`|3/3/3/0|3/3/3/0|3/3/1/0|3/3/1/0|
|term|`Term: Expression TermOpt;`|18/18/18/18|18/18/18/18|18/18/16/16|18/18/16/16|
|term|`TermOpt: TermOptGroup;`|8/8/8/0|8/8/8/0|8/8/6/0|8/8/6/0|
|term|`TermOptGroup: 'ASC';`|4/4/4/0|4/4/4/0|4/4/3/0|4/4/3/0|
|term|`TermOptGroup: 'DESC';`|8/8/8/0|8/8/8/0|8/8/6/0|8/8/6/0|
|term|`TermOpt: ;`|12/12/12/0|12/12/12/0|12/12/11/0|12/12/11/0|
|formula|`Formula: Expression;`|7/6/6/6|7/6/6/6|7/6/6/6|7/6/4/4|
|expression|`Expression: Atom ExpressionList;`|84/80/80/0|84/82/82/0|80/77/74/0|80/76/69/0|
|expression|`ExpressionList: ExpressionList Atom;`|32/28/28/0|32/30/30/0|32/29/29/0|32/28/28/0|
|expression|`ExpressionList: ;`|84/80/80/0|84/82/82/0|80/77/74/0|80/76/69/0|
|atom|`Atom: Reference;`|69/66/66/0|69/67/67/0|65/62/59/0|65/62/55/0|
|atom|`Atom: Parameter;`|10/9/9/0|10/9/9/0|10/9/9/0|10/9/9/0|
|atom|`Atom: Owner;`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|atom|`Atom: Exists;`|6/6/6/0|6/6/6/0|6/6/6/0|6/6/6/0|
|atom|`Atom: Scalar;`|21/21/21/0|21/21/21/0|21/21/20/0|21/21/17/0|
|atom|`Atom: Choice;`|19/19/19/0|19/19/19/0|19/19/19/0|19/19/19/0|
|atom|`Atom: Template;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/0/0|
|atom|`Atom: Environment;`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|atom|`Atom: NamedQuery;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|atom|`Atom: Filter;`|4/4/4/0|4/4/4/0|4/4/4/0|4/4/4/0|
|atom|`Atom: Search;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|atom|`Atom: Score;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|atom|`Atom: 'SQL_TOKEN';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|atom|`Atom: '(' AtomOpt ')';`|11/9/9/0|11/11/11/0|11/10/10/0|11/9/9/0|
|atom|`AtomOpt: Arguments;`|10/9/9/0|10/10/10/0|10/9/9/0|10/9/9/0|
|atom|`AtomOpt: ;`|1/0/0/0|1/1/1/0|1/1/1/0|1/0/0/0|
|arguments|`Arguments: Expression ArgumentsList;`|10/9/9/0|10/10/10/0|10/9/9/0|10/9/9/0|
|arguments|`ArgumentsList: ArgumentsList ',' Expression;`|6/6/6/0|6/6/6/0|6/6/6/0|6/6/6/0|
|arguments|`ArgumentsList: ;`|10/9/9/0|10/10/10/0|10/9/9/0|10/9/9/0|
|reference|`Reference: Field;`|86/83/83/39|86/84/84/40|82/79/76/36|82/79/72/35|
|reference|`Reference: Related;`|3/3/3/3|3/3/3/3|3/3/3/3|3/3/3/3|
|field|`Field: '$' 'WORD';`|86/83/83/39|86/84/84/40|82/79/76/36|82/79/72/35|
|related|`Related: Path '.' 'FIELD_NAME';`|5/5/5/3|5/5/5/3|5/5/5/3|5/5/5/3|
|path|`Path: Edge;`|71/71/71/70|71/71/71/70|66/66/65/64|66/66/62/61|
|path|`Path: Path '.' Edge;`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|edge|`Edge: '@' 'WORD';`|71/71/71/70|71/71/71/70|66/66/65/64|66/66/62/61|
|parameter|`Parameter: ':' 'WORD';`|12/11/11/2|12/11/11/2|12/11/11/2|12/11/11/2|
|owner|`Owner: '#THIS.' OwnerGroup;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|owner|`OwnerGroup: 'WORD';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|owner|`OwnerGroup: Related;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|named_query|`NamedQuery: '#' 'QUERY_NAME';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|exists|`Exists: Path '.exists' '(' ExistsOpt ')';`|6/6/6/6|6/6/6/6|6/6/6/6|6/6/6/6|
|exists|`ExistsOpt: Expression;`|5/5/5/0|5/5/5/0|5/5/5/0|5/5/5/0|
|exists|`ExistsOpt: ;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|scalar|`Scalar: Path '.' ScalarCall;`|23/23/23/21|23/23/23/21|23/23/22/20|23/23/19/17|
|scalar_call|`ScalarCall: 'count' '(' ScalarCallOpt ')';`|7/7/7/7|7/7/7/7|7/7/7/7|7/7/7/7|
|scalar_call|`ScalarCall: Numeric '(' Operand ')';`|20/20/20/18|20/20/20/18|20/20/19/17|20/20/16/14|
|scalar_call|`ScalarCallOpt: Operand;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|scalar_call|`ScalarCallOpt: ;`|6/6/6/0|6/6/6/0|6/6/6/0|6/6/6/0|
|numeric|`Numeric: 'sum';`|22/22/22/17|22/22/22/17|22/22/21/16|22/22/18/16|
|numeric|`Numeric: 'avg';`|4/4/4/4|4/4/4/4|4/4/4/4|4/4/1/1|
|numeric|`Numeric: 'min';`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|numeric|`Numeric: 'max';`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|operand|`Operand: OperandOpt Expression;`|21/21/21/19|21/21/21/19|21/21/20/18|21/21/17/15|
|operand|`OperandOpt: 'DISTINCT';`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|operand|`OperandOpt: ;`|19/19/19/0|19/19/19/0|19/19/18/0|19/19/15/0|
|choice|`Choice: Path '.' Selector '.' ChoiceResult;`|19/19/19/19|19/19/19/19|19/19/19/19|19/19/19/19|
|result|`ChoiceResult: 'WORD';`|16/16/16/14|16/16/16/14|16/16/16/14|16/16/16/14|
|result|`ChoiceResult: Related;`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|result|`ChoiceResult: Choice;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|result|`ChoiceResult: Scalar;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|selector|`Selector: SelectorGroup '(' Terms ')';`|10/10/10/10|10/10/10/10|10/10/10/10|10/10/10/10|
|selector|`SelectorGroup: '@min';`|5/5/5/5|5/5/5/5|5/5/5/5|5/5/5/5|
|selector|`SelectorGroup: '@max';`|7/7/7/7|7/7/7/7|7/7/7/7|7/7/7/7|
|selector|`Selector: '@' '(' SelectorOpt ')';`|9/9/9/9|9/9/9/9|9/9/9/9|9/9/9/9|
|selector|`SelectorOpt: Options;`|8/8/8/0|8/8/8/0|8/8/8/0|8/8/8/0|
|selector|`SelectorOpt: ;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|terms|`Terms: Term TermsList;`|15/15/15/15|15/15/15/15|15/15/15/15|15/15/15/15|
|terms|`TermsList: TermsList 'TERM_COMMA' Term;`|3/3/3/0|3/3/3/0|3/3/3/0|3/3/3/0|
|terms|`TermsList: ;`|15/15/15/0|15/15/15/0|15/15/15/0|15/15/15/0|
|options|`Options: ChoiceOption OptionsList;`|8/8/8/8|8/8/8/8|8/8/8/8|8/8/8/8|
|options|`OptionsList: OptionsList ',' ChoiceOption;`|7/7/7/0|7/7/7/0|7/7/7/0|7/7/7/0|
|options|`OptionsList: ;`|8/8/8/0|8/8/8/0|8/8/8/0|8/8/8/0|
|option|`ChoiceOption: ChoiceOptionOpt ChoiceOptionGroup;`|6/6/6/6|6/6/6/6|6/6/6/6|6/6/6/6|
|option|`ChoiceOptionGroup: Expression;`|4/4/4/0|4/4/4/0|4/4/4/0|4/4/4/0|
|option|`ChoiceOptionGroup: 'STRING';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|option|`ChoiceOptionGroup: 'QUOTED_NAME';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|option|`ChoiceOption: 'order_by' '=' ChoiceOptionGroup0;`|8/8/8/8|8/8/8/8|8/8/8/8|8/8/8/8|
|option|`ChoiceOptionGroup0: Terms;`|5/5/5/0|5/5/5/0|5/5/5/0|5/5/5/0|
|option|`ChoiceOptionGroup0: 'STRING';`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|option|`ChoiceOptionGroup0: 'QUOTED_NAME';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|option|`ChoiceOption: 'limit' '=' '1';`|3/3/3/3|3/3/3/3|3/3/3/3|3/3/3/3|
|option|`ChoiceOptionOpt: 'condition' '=';`|4/4/4/0|4/4/4/0|4/4/4/0|4/4/4/0|
|option|`ChoiceOptionOpt: ;`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|bundle|`Bundle: Path BundleOpt BundleName '(' Item BundleList ')';`|23/23/23/23|23/23/23/23|18/18/18/18|18/18/18/18|
|bundle|`BundleList: BundleList ',' Item;`|15/15/15/0|15/15/15/0|15/15/15/0|15/15/15/0|
|bundle|`BundleList: ;`|23/23/23/0|23/23/23/0|18/18/18/0|18/18/18/0|
|bundle|`BundleOpt: Ordering;`|3/3/3/0|3/3/3/0|1/1/1/0|1/1/1/0|
|bundle|`BundleOpt: ;`|20/20/20/0|20/20/20/0|17/17/17/0|17/17/17/0|
|bundle_name|`BundleName: '.aggregate';`|23/23/23/23|23/23/23/23|18/18/18/18|18/18/18/18|
|ordering|`Ordering: '.order_by' '(' OrderingGroup ')';`|3/3/3/3|3/3/3/3|1/1/1/1|1/1/1/1|
|ordering|`OrderingGroup: 'STRING';`|2/2/2/2|2/2/2/2|1/1/1/1|1/1/1/1|
|ordering|`OrderingGroup: 'QUOTED_NAME';`|1/1/1/1|1/1/1/1|0/0/0/0|0/0/0/0|
|item|`Item: Measure;`|23/23/23/23|23/23/23/23|18/18/18/18|18/18/18/18|
|item|`Item: Pivot;`|13/13/13/13|13/13/13/13|13/13/13/13|13/13/13/13|
|measure|`Measure: 'count' '(' ')' MeasureOpt;`|15/15/15/15|15/15/15/15|15/15/15/15|15/15/15/15|
|measure|`Measure: Numeric '(' Value MeasureList ')' MeasureOpt0;`|4/4/4/4|4/4/4/4|4/4/4/4|4/4/4/4|
|measure|`MeasureList: MeasureList ',' Value;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|measure|`MeasureList: ;`|4/4/4/0|4/4/4/0|4/4/4/0|4/4/4/0|
|measure|`Measure: 'join' '(' Expression ',' Expression MeasureOpt1 ')' MeasureOpt2;`|3/3/3/3|3/3/3/3|0/0/0/0|0/0/0/0|
|measure|`Measure: MeasureGroup '(' MeasureOpt3 ')' MeasureOpt4;`|2/2/2/2|2/2/2/2|0/0/0/0|0/0/0/0|
|measure|`MeasureGroup: 'to_json';`|2/2/2/0|2/2/2/0|0/0/0/0|0/0/0/0|
|measure|`MeasureGroup: 'to_xml';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt4: Alias;`|1/1/1/0|1/1/1/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt4: ;`|1/1/1/0|1/1/1/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt3: Columns;`|1/1/1/0|1/1/1/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt3: ;`|1/1/1/0|1/1/1/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt2: Alias;`|2/2/2/0|2/2/2/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt2: ;`|1/1/1/0|1/1/1/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt1: ',' Expression;`|1/1/1/0|1/1/1/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt1: ;`|2/2/2/0|2/2/2/0|0/0/0/0|0/0/0/0|
|measure|`MeasureOpt0: Alias;`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|measure|`MeasureOpt0: ;`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|measure|`MeasureOpt: Alias;`|11/11/11/0|11/11/11/0|11/11/11/0|11/11/11/0|
|measure|`MeasureOpt: ;`|4/4/4/0|4/4/4/0|4/4/4/0|4/4/4/0|
|value|`Value: Expression ValueOpt;`|4/4/4/4|4/4/4/4|4/4/4/4|4/4/4/4|
|value|`ValueOpt: Alias;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|value|`ValueOpt: ;`|3/3/3/0|3/3/3/0|3/3/3/0|3/3/3/0|
|pivot|`Pivot: 'pivot' '=' '(' Dimension ',' Domain ')';`|13/13/13/13|13/13/13/13|13/13/13/13|13/13/13/13|
|dimension|`Dimension: Reference;`|6/6/6/6|6/6/6/6|6/6/6/6|6/6/6/6|
|dimension|`Dimension: 'EXTRACT' '(' Part 'FROM' Reference ')';`|7/7/7/7|7/7/7/7|7/7/7/7|7/7/7/7|
|part|`Part: 'YEAR';`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|part|`Part: 'MONTH';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|part|`Part: 'DAY';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|part|`Part: 'HOUR';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|part|`Part: 'MINUTE';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|part|`Part: 'SECOND';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|domain|`Domain: '[' DomainGroup ']';`|13/13/13/13|13/13/13/13|13/13/13/13|13/13/13/13|
|domain|`DomainGroup: Integer ':' Integer;`|4/4/4/0|4/4/4/0|4/4/4/0|4/4/4/0|
|domain|`DomainGroup: Integers;`|7/7/7/0|7/7/7/0|7/7/7/0|7/7/7/0|
|domain|`DomainGroup: Labels;`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|integers|`Integers: Integer IntegersList;`|7/7/7/7|7/7/7/7|7/7/7/7|7/7/7/7|
|integers|`IntegersList: IntegersList ',' Integer;`|7/7/7/0|7/7/7/0|7/7/7/0|7/7/7/0|
|integers|`IntegersList: ;`|7/7/7/0|7/7/7/0|7/7/7/0|7/7/7/0|
|integer|`Integer: IntegerOpt 'DIGITS';`|11/11/11/11|11/11/11/11|11/11/11/11|11/11/11/11|
|integer|`IntegerOpt: '-';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|integer|`IntegerOpt: ;`|11/11/11/0|11/11/11/0|11/11/11/0|11/11/11/0|
|labels|`Labels: 'LABEL' LabelsList;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|labels|`LabelsList: LabelsList ',' 'LABEL';`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|labels|`LabelsList: ;`|2/2/2/0|2/2/2/0|2/2/2/0|2/2/2/0|
|filter|`Filter: '#IN_RANGE' '(' Bound ',' Bound ',' Bound ')';`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|filter|`Filter: '#PERIOD' '(' Simple ',' FilterOpt 'WORD' ')';`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|filter|`FilterOpt: ':';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|filter|`FilterOpt: ;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|simple|`Simple: Reference;`|5/5/5/5|5/5/5/5|5/5/5/5|5/5/5/5|
|simple|`Simple: 'WORD';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/1/1|
|bound|`Bound: Simple;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|bound|`Bound: Parameter;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|bag|`Bag: BagGroup '(' Simple ')' BagOpt;`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|bag|`BagGroup: '#BAG';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|bag|`BagGroup: '#BAGCOLS';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|bag|`BagOpt: 'AS' 'WORD';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|bag|`BagOpt: ;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|environment|`Environment: '#ENV(' 'ENV_KEY' EnvironmentOpt ')';`|2/2/2/2|2/2/2/2|2/2/2/2|2/2/2/2|
|environment|`EnvironmentOpt: ',' 'ENV_KEY';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|environment|`EnvironmentOpt: ;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/1/0|
|template|`Template: '#TEMPLATE' '(' 'STRING' TemplateList ')';`|1/1/1/1|1/1/1/1|1/1/1/1|1/1/0/0|
|template|`TemplateList: TemplateList ',' Expression 'AS' 'WORD';`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/0/0|
|template|`TemplateList: ;`|1/1/1/0|1/1/1/0|1/1/1/0|1/1/0/0|
|search|`Search: '#TSQUERY' SearchOpt '(' Reference ',' Input SearchOpt0 ')';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|search|`Search: '#VECQUERY' SearchOpt1 '(' Reference ',' Input ')';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|search|`SearchOpt1: Channel;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|search|`SearchOpt1: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|search|`SearchOpt0: ',' Input;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|search|`SearchOpt0: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|search|`SearchOpt: Channel;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|search|`SearchOpt: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|input|`Input: Reference;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|input|`Input: Parameter;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|channel|`Channel: '_' 'WORD';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`Score: '#VECRANK' ScoreOpt;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`Score: '#TSRANK' ScoreOpt0 ScoreOpt1;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`Score: '#TSHEADLINE' ScoreOpt2 '(' Reference ScoreOpt3 ')';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt3: ',' 'STRING';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt3: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt2: Channel;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt2: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt1: '(' ScoreOpt4 ')';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt4: RankArgs;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt4: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt1: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt0: Channel;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt0: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt: Channel;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|score|`ScoreOpt: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|rank_args|`RankArgs: 'DIGITS';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|rank_args|`RankArgs: Weights RankArgsOpt;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|rank_args|`RankArgsOpt: ',' 'DIGITS';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|rank_args|`RankArgsOpt: ;`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|
|weights|`Weights: '[' 'NUMBER' ',' 'NUMBER' ',' 'NUMBER' ',' 'NUMBER' ']';`|0/0/0/0|0/0/0/0|0/0/0/0|0/0/0/0|

### Esiti per caso

|Caso|sqlite|duckdb|mysql|mssql|
|---|---|---|---|---|
|1|equal|equal|equal|equal|
|2|equal|equal|equal|equal|
|3|equal|equal|equal|equal|
|4|equal|equal|equal|equal|
|5|equal|equal|equal|equal|
|6|equal|equal|both_rejected|both_rejected|
|7|equal|equal|equal|equal|
|8|equal|equal|equal|equal|
|9|equal|equal|equal|equal|
|10|equal|equal|equal|equal|
|11|equal|equal|equal|equal|
|12|postgres_only|postgres_only|postgres_only|postgres_only|
|13|postgres_only|postgres_only|postgres_only|postgres_only|
|14|postgres_only|postgres_only|postgres_only|postgres_only|
|15|equal|equal|equal|equal|
|16|equal|equal|both_rejected|both_rejected|
|17|equal|equal|equal|equal|
|18|equal|equal|equal|equal|
|19|equal|equal|equal|equal|
|20|equal|equal|equal|equal|
|21|postgres_only|postgres_only|postgres_only|postgres_only|
|22|postgres_only|postgres_only|postgres_only|postgres_only|
|23|equal|equal|equal|equal|
|24|equal|equal|execution_difference|execution_difference|
|25|equal|equal|equal|equal|
|26|equal|equal|equal|equal|
|27|equal|equal|equal|execution_difference|
|28|equal|equal|equal|equal|
|29|equal|equal|equal|equal|
|30|equal|equal|equal|execution_difference|
|31|both_rejected|both_rejected|both_rejected|both_rejected|
|32|both_rejected|both_rejected|both_rejected|both_rejected|
|33|both_rejected|both_rejected|both_rejected|both_rejected|
|34|both_rejected|both_rejected|both_rejected|both_rejected|
|35|both_rejected|both_rejected|both_rejected|both_rejected|
|36|both_rejected|both_rejected|both_rejected|both_rejected|
|37|both_rejected|both_rejected|both_rejected|both_rejected|
|38|both_errors|both_errors|both_errors|both_errors|
|39|both_errors|both_errors|both_errors|both_errors|
|40|both_errors|equal|both_errors|both_errors|
|41|equal|equal|equal|equal|
|42|both_rejected|both_rejected|both_rejected|both_rejected|
|43|both_rejected|both_rejected|both_rejected|both_rejected|
|44|equal|equal|equal|equal|
|45|equal|equal|equal|equal|
|46|both_rejected|both_rejected|both_rejected|both_rejected|
|47|both_rejected|both_rejected|both_rejected|both_rejected|
|48|both_rejected|both_rejected|both_rejected|both_rejected|
|49|both_rejected|both_rejected|both_rejected|both_rejected|
|50|equal|equal|equal|equal|
|51|equal|equal|equal|equal|
|52|equal|equal|equal|equal|
|53|both_rejected|both_rejected|both_rejected|both_rejected|
|54|equal|equal|equal|equal|
|55|equal|equal|equal|equal|
|56|equal|equal|equal|equal|
|57|equal|equal|equal|equal|
|58|both_rejected|both_rejected|both_rejected|both_rejected|
|59|equal|equal|equal|equal|
|60|both_rejected|both_rejected|both_rejected|both_rejected|
|61|equal|equal|equal|equal|
|62|equal|equal|equal|execution_difference|
|63|equal|equal|equal|equal|
|64|equal|equal|equal|equal|
|65|equal|equal|equal|equal|
|66|equal|equal|equal|equal|
|67|equal|equal|equal|equal|
|68|equal|equal|equal|equal|
|69|equal|equal|equal|equal|
|70|equal|equal|equal|equal|
|71|postgres_only|postgres_only|postgres_only|postgres_only|
|72|postgres_only|postgres_only|postgres_only|postgres_only|
|73|equal|equal|equal|equal|
|74|equal|equal|equal|equal|
|75|equal|equal|both_rejected|both_rejected|
|76|equal|equal|equal|equal|
|77|equal|equal|equal|equal|
|78|equal|equal|equal|equal|
|79|equal|equal|execution_difference|execution_difference|
|80|equal|equal|equal|equal|
|81|equal|equal|equal|equal|
|82|equal|equal|equal|equal|
|83|equal|equal|execution_difference|execution_difference|
|84|equal|equal|equal|equal|
|85|equal|equal|equal|equal|
|86|equal|equal|equal|equal|
|87|equal|equal|equal|equal|
|88|equal|equal|equal|equal|
|89|equal|equal|equal|equal|
|90|equal|equal|equal|equal|
|91|equal|equal|equal|equal|
|92|equal|equal|equal|equal|
|93|equal|equal|equal|equal|
|94|both_rejected|both_rejected|both_rejected|both_rejected|
|95|both_rejected|both_rejected|both_rejected|both_rejected|
|96|both_rejected|both_rejected|both_rejected|both_rejected|
|97|both_rejected|both_rejected|both_rejected|both_rejected|
|98|both_rejected|both_rejected|both_rejected|both_rejected|
|99|both_rejected|both_rejected|both_rejected|both_rejected|
|100|both_rejected|both_rejected|both_rejected|both_rejected|
|101|both_rejected|both_rejected|both_rejected|both_rejected|
|102|both_rejected|both_rejected|both_rejected|both_rejected|
|103|equal|equal|equal|equal|
|104|equal|equal|equal|equal|
|105|equal|equal|equal|equal|
|106|equal|equal|equal|equal|
|107|equal|equal|equal|equal|
|108|equal|equal|equal|equal|
|109|equal|equal|equal|equal|
|110|equal|equal|equal|equal|
|111|equal|equal|equal|equal|
|112|equal|equal|equal|equal|
|113|equal|equal|equal|equal|
|114|equal|equal|equal|equal|
|115|postgres_only|postgres_only|postgres_only|postgres_only|
|116|both_errors|equal|equal|both_errors|
|117|equal|equal|equal|equal|
|118|equal|equal|equal|equal|
|119|equal|equal|both_rejected|both_rejected|
|120|equal|equal|both_rejected|both_rejected|
|121|equal|equal|equal|equal|
|122|equal|equal|equal|equal|
|123|equal|equal|equal|equal|
|124|equal|equal|equal|equal|
|125|equal|equal|equal|equal|
|126|equal|equal|equal|equal|
|127|equal|equal|equal|equal|
|128|postgres_only|postgres_only|postgres_only|postgres_only|
|129|postgres_only|postgres_only|postgres_only|postgres_only|
|130|postgres_only|postgres_only|postgres_only|postgres_only|
|131|postgres_only|postgres_only|postgres_only|postgres_only|
|132|postgres_only|postgres_only|postgres_only|postgres_only|
|133|postgres_only|postgres_only|postgres_only|postgres_only|
|134|postgres_only|postgres_only|postgres_only|postgres_only|
|135|equal|equal|equal|equal|
|136|equal|equal|equal|equal|
|137|equal|equal|equal|execution_difference|
|138|both_rejected|both_rejected|both_rejected|both_rejected|
|139|both_rejected|both_rejected|both_rejected|both_rejected|
|140|postgres_only|postgres_only|postgres_only|postgres_only|
|141|postgres_only|postgres_only|postgres_only|postgres_only|
|142|postgres_only|postgres_only|postgres_only|postgres_only|
|143|postgres_only|postgres_only|postgres_only|postgres_only|
|144|both_rejected|both_rejected|both_rejected|both_rejected|
|145|both_rejected|both_rejected|both_rejected|both_rejected|
|146|both_rejected|both_rejected|both_rejected|both_rejected|
|147|both_rejected|both_rejected|both_rejected|both_rejected|
|148|both_rejected|both_rejected|both_rejected|both_rejected|
|149|both_rejected|both_rejected|both_rejected|both_rejected|
|150|rust_rejected|rust_rejected|rust_rejected|rust_rejected|
|151|rust_rejected|rust_rejected|rust_rejected|rust_rejected|
|152|both_rejected|both_rejected|both_rejected|both_rejected|
|153|equal|equal|equal|equal|
|154|equal|equal|equal|equal|
|155|equal|equal|equal|equal|
|156|equal|equal|equal|equal|
|157|equal|equal|equal|equal|
|158|both_rejected|both_rejected|both_rejected|both_rejected|
|159|both_rejected|both_rejected|both_rejected|both_rejected|

### Confronti aggiuntivi tra motori

Quando il database respinge il SQL Python ma esegue quello Rust, il confronto aggiuntivo usa i risultati Python verificati su altri motori. Controlla nomi, valori, parametri, molteplicità e ordine se richiesto. Le date sono espresse in formato ISO. I tipi dei cursori restano specifici del motore. L’esito locale rimane invariato.

|Motore Rust|Caso|Dati|Riferimenti concordi|Discordi|
|---|---|---|---|---|
|mysql|24|empty|sqlite, duckdb|—|
|mysql|24|populated|sqlite, duckdb|—|
|mysql|24|ties|sqlite, duckdb|—|
|mysql|79|empty|sqlite, duckdb|—|
|mysql|79|populated|sqlite, duckdb|—|
|mysql|79|ties|sqlite, duckdb|—|
|mysql|83|empty|sqlite, duckdb|—|
|mysql|83|populated|sqlite, duckdb|—|
|mysql|83|ties|sqlite, duckdb|—|
|mssql|24|empty|sqlite, duckdb|—|
|mssql|24|populated|sqlite, duckdb|—|
|mssql|24|ties|sqlite, duckdb|—|
|mssql|27|empty|sqlite, duckdb, mysql|—|
|mssql|27|populated|sqlite, duckdb, mysql|—|
|mssql|27|ties|sqlite, duckdb, mysql|—|
|mssql|30|empty|sqlite, duckdb, mysql|—|
|mssql|30|populated|—|sqlite, duckdb, mysql|
|mssql|30|ties|—|sqlite, duckdb, mysql|
|mssql|62|empty|sqlite, duckdb, mysql|—|
|mssql|62|populated|—|sqlite, duckdb, mysql|
|mssql|62|ties|—|sqlite, duckdb, mysql|
|mssql|79|empty|sqlite, duckdb|—|
|mssql|79|populated|sqlite, duckdb|—|
|mssql|79|ties|sqlite, duckdb|—|
|mssql|83|empty|sqlite, duckdb|—|
|mssql|83|populated|sqlite, duckdb|—|
|mssql|83|ties|sqlite, duckdb|—|
|mssql|137|empty|sqlite, duckdb, mysql|—|
|mssql|137|populated|—|sqlite, duckdb, mysql|
|mssql|137|ties|—|sqlite, duckdb, mysql|
