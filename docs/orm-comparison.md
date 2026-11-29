# La stessa lettura con Asqueel, Diesel e SeaORM

Il caso è una lista di fatture, filtrata per cliente e ordinata per importo decrescente e ID crescente. Ogni riga contiene ID fattura, nome cliente e importo. In tutti gli esempi si assume che il modello e la relazione fattura-cliente siano già dichiarati. I tre frammenti arrivano alla costruzione della query. Il codice Asqueel fa parte della prova eseguibile; quelli Diesel e SeaORM sono adattamenti illustrativi delle API ufficiali.

### Asqueel

```rust
invoice.query(kw! {
    columns: "$id, $client, $amount",
    where: "$customer_id = :customer",
    sqlparams: kw! { customer: customer_id },
    order_by: "$amount DESC, $id ASC",
})?
```

`$client` è un nome scelto dall’autore del modello per `@customer_id.name`. Il consumatore può usarlo anche senza conoscere i nomi fisici `customer_ref` e `full_name`. Per capire il costo della lettura deve aprire la dichiarazione dell’alias o guardare il SQL. Un refuso nel nome logico arriva al compilatore di query quando il programma gira. [Modello](../examples/support/sales.rs) · [Query eseguibile](../examples/sales_query.rs)

### Diesel

```rust
use diesel::prelude::*;

let query = invoice::table
    .left_join(customer::table)
    .filter(invoice::customer_ref.eq(customer_id))
    .select((invoice::id, customer::full_name.nullable(), invoice::net_amount))
    .order((invoice::net_amount.desc(), invoice::id.asc()));
```

Qui i moduli provengono dallo schema Diesel, con un’associazione di join fra `customer_ref` e la chiave del cliente. Il chiamante vede subito il join. `.nullable()` rende esplicito che il lato destro di un left join può mancare. La DSL usa tipi Rust per controllare molte incompatibilità tra colonne, espressioni e risultati durante la compilazione. Il risultato di questa proiezione può essere letto per posizione in una tupla. Il progetto può raccogliere proiezioni e query ricorrenti in codice Rust condiviso. [Schema Diesel](https://diesel.rs/guides/schema-in-depth/) · [Join e nullabilità](https://diesel.rs/guides/relations/)

### SeaORM

```rust
use sea_orm::{ColumnTrait, EntityTrait, JoinType, QueryFilter, QueryOrder,
              QuerySelect, RelationTrait};

let query = invoice::Entity::find()
    .select_only()
    .column(invoice::Column::Id)
    .column_as(customer::Column::FullName, "client")
    .column_as(invoice::Column::NetAmount, "amount")
    .join(JoinType::LeftJoin, invoice::Relation::Customer.def())
    .filter(invoice::Column::CustomerRef.eq(customer_id))
    .order_by_desc(invoice::Column::NetAmount)
    .order_by_asc(invoice::Column::Id);
```

Le colonne e la relazione sono varianti dichiarate dall’entità, individuabili dall’IDE. La proiezione può essere caricata in una tupla o in un modello parziale. SeaORM offre anche modelli parziali derivati. Il frammento rende visibili le tre colonne per consentire il confronto. Per un servizio che legge e modifica entità su PostgreSQL sono già disponibili esecuzione async e scritture tramite `ActiveModel`. [Proiezioni](https://www.sea-ql.org/SeaORM/docs/advanced-query/custom-select/) · [Join](https://www.sea-ql.org/SeaORM/docs/advanced-query/advanced-joins/) · [Scritture](https://www.sea-ql.org/SeaORM/docs/basic-crud/insert/)

## Dove cambia il lavoro per chi sviluppa

| Quando… | Asqueel Rust | Diesel | SeaORM |
|---|---|---|---|
| Si cambia il nome di un campo | Il nome logico può restare stabile dopo una variazione del nome SQL. Le stringhe che usano un nome logico rimosso vanno esercitate nei test. | I riferimenti a una colonna rimossa dallo schema Rust falliscono in compilazione. | Lo stesso vale per una variante rimossa dall’enum delle colonne dell’entità. |
| Più schermate mostrano lo stesso dato derivato | L’alias o la formula si dichiara una volta e diventa selezionabile per nome. Gruppi, tipi e default sono ispezionabili nella Bag del modello. | L’espressione o la proiezione si può condividere come codice Rust tipizzato. | Una proiezione o un modello parziale può essere condiviso fra query. |
| Si deve consegnare oggi un servizio PostgreSQL | Il port copre query con proiezione esplicita, un filtro di uguaglianza parametrico, ordinamento, una relazione diretta e i casi di formula documentati. Fetch e CRUD nativi presenti nel crate usano SQLite. | Connessione PostgreSQL, caricamento dei risultati, scritture e migrazioni fanno parte del percorso documentato. | Connessione PostgreSQL async, lettura e scrittura di entità e strumenti di migrazione fanno parte del percorso documentato. |

Le guide ufficiali descrivono i percorsi PostgreSQL. [Diesel, applicazione completa](https://diesel.rs/guides/getting-started/) · [SeaORM, database e runtime](https://www.sea-ql.org/SeaORM/docs/install-and-config/database-and-async-runtime/) · [SeaORM, migrazioni](https://www.sea-ql.org/SeaORM/docs/migration/setting-up-migration/).

**La mia valutazione.** Il vantaggio più interessante di Asqueel appare quando chi scrive la query è diverso da chi mantiene il modello. Un autore dichiara cosa significa “cliente della fattura”; report e schermate possono chiederlo per nome. La parità della Bag Python/Rust dà a questa idea una base verificabile. Generare interfacce o report da quei metadati è un possibile sviluppo futuro. Per chi mantiene poche query statiche in un solo servizio Rust, i controlli anticipati di Diesel o le entità async di SeaORM possono valere più della brevità di `$client`.

La prova confronta leggibilità e capacità disponibili. Per giudicare le prestazioni servirebbero misure di compilazione del piano, esecuzione e caricamento delle righe su carichi rappresentativi. [Prova pratica](syntax-review.md)
