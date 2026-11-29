# Regola del port Asqueel

Per ogni modifica funzionale all’ORM Rust, parti dal checkout di Asqueel Python. Individua l’entry point, le funzioni chiamate, l’ordine dei passaggi, lo stato condiviso tra le fasi e il punto in cui il driver interviene. Riporta in Rust quelle decisioni, inclusi valori di default, errori e momento in cui si manifestano.

Usa i test Python per costruire l’oracolo. Per le query confronta il piano SQL nominato, i parametri e le righe ordinate sul database reale. Se un adapter cambia i parametri o i placeholder, verifica anche quel passaggio. PostgreSQL è il target principale. Esegui il confronto anche su SQLite quando il comportamento è supportato da entrambi.

Una coincidenza di output dimostra il caso eseguito. Per dichiarare portato un algoritmo, indica anche la corrispondenza tra le funzioni e le strutture dei due sorgenti. Registra i rami mancanti e gli adattamenti necessari per Rust o per il driver. Il riferimento per il lavoro già esaminato è [l’audit di parità](docs/parity-audit.md).
