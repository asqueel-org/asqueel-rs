# Prova di lettura · fatture e clienti

Devi mostrare le fatture di un cliente con il suo nome e l’importo, dalla più cara alla meno cara. Due fatture con lo stesso importo devono comparire in ordine di ID. Questa è la chiamata Asqueel usata nell’esempio eseguibile.

```rust
invoice.query(kw! {
    columns: "$id, $client, $amount",
    where: "$customer_id = :customer",
    sqlparams: kw! { customer: customer_id },
    order_by: "$amount DESC, $id ASC",
})
```

Prima di proseguire, prova a rispondere a due domande. Da quale tabella arriva `$client`? Se cambia solo il valore richiesto dal cliente 1 al cliente 2, quale parte della chiamata cambieresti? Annota dove hai dovuto consultare il codice. [Funzione completa](../examples/sales_query.rs)

## Dove nasce il nome del cliente

```rust
invoice
    .column("customer_id", kw! { dtype: "I", sqlname: "customer_ref" })?
    .relation("sales.customer.id", kw! {})?;
invoice.alias_column("client", "@customer_id.name", kw! {})?;
```

`customer_id` è un campo logico della fattura. `@customer_id.name` segue la relazione fino al nome del cliente. L’alias espone quel valore con il nome `client`. Nella query, `$` introduce un campo del modello e `:customer` identifica il parametro che riceve il valore Rust `customer_id`. Il compilatore risolve i nomi fisici e genera un solo `LEFT JOIN`. [Modello sales completo](../examples/support/sales.rs)

## Dove finisce una colonna

```rust
let mut cc = customer.colgroup("address", kw! { name_long: "Indirizzo", col_dtype: "T" })?;
cc.column("street", kw! {})?;
cc.column("city", kw! {})?;
cc.column("postal_code", kw! { dtype: "A", size: "10" })?;
customer.column("email", kw! { dtype: "T", unique: true })?;
```

Tutte e quattro le colonne appartengono a `sales.customer`. Il ricevitore `cc` aggiunge le prime tre al gruppo `address`; il gruppo assegna il tipo testo a `street` e `city`. Il codice postale dichiara il proprio tipo. L’email è dichiarata direttamente sulla tabella. `kw!{}` lascia i default del metodo e `?` restituisce al chiamante un eventuale errore.

**Prova di modifica.** Aggiungi `province` al gruppo, con lo stesso tipo di `city`. Poi, nella query delle fatture, mantieni gli importi decrescenti e inverti l’ordine delle sole fatture a pari importo. Prima di eseguire, scrivi quali ID ti aspetti per Ada. Per la revisione basta riportare le due righe cambiate, l’ordine previsto e il primo punto in cui hai esitato.

## Eseguire la prova

Servono Cargo con Rust stable (prova eseguita con 1.91.1) e le librerie di sviluppo SQLite richieste da `rusqlite`. Nel pacchetto ZIP ci sono anche il crate locale Genro Bag, la grammatica del modello e `Cargo.lock`. Cargo può scaricare le dipendenze di registro al primo avvio. Lancia i comandi dalla directory del `Cargo.toml` di Asqueel.

```sh
cargo run --quiet --example sales_query -- --sql 1
cargo test --workspace
```

Il primo comando stampa il SQL con il parametro `:customer` e la mappa dei valori. Ripetilo con `2` per vedere cosa cambia. Il secondo include il test che verifica i default e l’ordine delle colonne del gruppo. [Test del builder](../tests/keywords.rs)

Per leggere le righe vere, usa un database PostgreSQL di prova su cui puoi creare tabelle temporanee. Con una connessione già configurata per `psql`, esegui questo comando.

```sh
cargo run --quiet --example sales_query -- --demo-pg 1 | psql -X
```

Se necessario aggiungi `-d nome_database` a `psql`. La demo crea le tabelle in `pg_temp`, carica due clienti e cinque fatture ed esegue il SELECT prima del `ROLLBACK`. Una fattura ha il cliente nullo. [Dati della prova](../tests/fixtures/sales-review.sql)

Per eseguire la stessa lettura da Rust con `query.fetch(&mut tx)?`, indica il socket o l’host del tuo PostgreSQL locale. Ometti l’ID finale per leggere anche la fattura senza cliente.

```sh
ASQUEEL_PG_DSN="host=/tmp dbname=postgres" cargo run --example sales_query -- --fetch-pg 1
```

<details>
<summary>Risultato atteso e controllo della modifica</summary>

Con la query originale, il cliente 1 restituisce queste righe.

| id | client | amount |
|---:|---|---:|
| 4 | Ada | 18.75 |
| 1 | Ada | 12.50 |
| 2 | Ada | 12.50 |

Con `$id DESC` come secondo criterio, l’ordine diventa `4, 2, 1`. Con il cliente 2 si ottiene la sola fattura `3` di Bea, da `99.99`. Nel modello, `cc.column("province", kw! {})?;` eredita il tipo `T`. Il test di parità Python usa il modello originale come riferimento.

</details>

## Che cosa annotare nella valutazione

| Domanda per il revisore | Evidenza da restituire |
|---|---|
| Hai trovato il metodo giusto con il completamento di `cc.` e `invoice.`? | Il primo nome che hai cercato e quello che hai usato. |
| Hai potuto prevedere il join e l’ordinamento? | La tua previsione prima di vedere il SQL e l’eventuale differenza. |
| Dove ti aspetti di scoprire un refuso in `$amunt`, in `order_by` o in una chiave ripetuta di `kw!`? | Prova un errore alla volta e annota il messaggio e quando compare. |
| Che cosa terresti o cambieresti? | Una riga concreta, la variante che proporresti e il motivo. |

Rust vede i metodi del builder e i tipi accettati dal ricevitore. La macro rileva in compilazione due keyword identiche nella stessa invocazione. Una chiave di query sconosciuta o un campo scritto male dentro una stringa produce invece un errore quando Asqueel costruisce il piano. Per valutare quanto conta questa differenza nella tua applicazione, confronta la stessa lettura con le altre due API. [Confronto con Diesel e SeaORM](orm-comparison.md)
