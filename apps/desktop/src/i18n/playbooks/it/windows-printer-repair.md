---
name: windows-printer-repair
description: Risolvi i blocchi della coda di stampa, le stampanti offline e i problemi dello spooler su Windows
platform: windows
last_reviewed: 2026-03-04
author: noah-team
source: bundled
emoji: 🖨️
---

# Riparazione della stampa su Windows

## Quando si applica
L'utente non riesce a stampare, i processi restano in coda, la stampante risulta offline o non viene rilevata, oppure Windows indica che il driver non è disponibile.

## Controllo rapido
Usa `win_print_queue` per vedere i processi in attesa e `win_printer_list` per elencare le stampanti configurate.
- Se non risultano stampanti configurate, la stampante non è mai stata aggiunta o è stata rimossa. Passa all'escalation.
- Se risultano stampanti, segui la procedura.

## Procedura standard (segui l'ordine)

### 1. Sblocca la coda di stampa
Usa `win_cancel_print_jobs` per annullare tutti i processi in attesa.
Un solo processo bloccato impedisce a quelli successivi di partire. Svuotare la coda e ristampare è il rimedio più rapido.

### 2. Riavvia lo spooler di stampa
Usa `win_restart_spooler` per riavviare il servizio Spooler di stampa di Windows.
Il riavvio azzera lo stato del servizio e ripristina le connessioni. Lo spooler spesso si blocca dopo alcuni processi non riusciti.

Se `win_restart_spooler` non riesce, prova manualmente con `shell_run`:
```
net stop spooler
del /Q /F %systemroot%\System32\spool\PRINTERS\*
net start spooler
```
La procedura rimuove anche eventuali file di spool danneggiati.

### 3. Controlla la connessione della stampante
Il tipo di stampante compare in `win_printer_list`:
- **Stampante di rete:** usa `win_ping` con l'indirizzo IP della stampante. Se non risponde, potrebbe essere spenta o disconnessa dalla rete.
- **Stampante USB:** scollega e ricollega il cavo. Se usi un hub USB, prova a collegarla direttamente.
- **Stampante condivisa (SMB):** usa `shell_run` con `net view \\printserver` per verificare se il server di stampa è raggiungibile.

### 4. Aggiorna o reinstalla il driver
Se Windows segnala che il driver non è disponibile:
- Apri Impostazioni → Bluetooth e dispositivi → Stampanti e scanner → seleziona la stampante → Rimuovi.
- Aggiungila di nuovo da Impostazioni → Aggiungi stampante. Lascia che Windows la cerchi oppure inserisci manualmente l'indirizzo IP.
- Spesso il driver corretto è disponibile su Windows Update. Altrimenti scaricalo dal sito del produttore.

> I passaggi 1 e 2 risolvono circa l'80% dei problemi di stampa su Windows. La causa più comune è un processo bloccato che ha mandato in errore lo spooler.

## Avvertenze
- **La stampante è accesa ma risulta offline:** fai clic con il pulsante destro sulla stampante in Impostazioni → Stampanti e scanner → apri la coda di stampa → menu Stampante → disattiva «Usa stampante offline». Windows a volte attiva questa opzione dopo un processo non riuscito.
- **Stampanti duplicate dopo Windows Update:** Windows a volte crea delle copie. Rimuovi i duplicati in Impostazioni → Stampanti e scanner.
- **Accesso negato a una stampante condivisa:** le credenziali potrebbero essere cambiate. Usa `shell_run` con `net use \\printserver\sharename /delete`, poi riconnettiti.
- **Stampa in PDF assente:** usa `shell_run` con `powershell -Command "Enable-WindowsOptionalFeature -Online -FeatureName 'Printing-PrintToPDFServices-Features'"`.

## Segnali utili
- **«Ieri stampava»:** potrebbe esserci un processo bloccato. Prova i passaggi 1 e 2.
- **«La stampante risulta offline»:** controlla alimentazione e rete, poi disattiva «Usa stampante offline» come indicato sopra.
- **«Stampa dagli altri computer, ma non dal mio»:** verifica il driver su questo PC (passaggio 4).
- **«Stampa pagine vuote o incomprensibili»:** il driver potrebbe essere incompatibile. Rimuovi e aggiungi di nuovo la stampante con il driver corretto (passaggio 4).
- **«Nessuno riesce a stampare»:** potrebbe essere fuori servizio il server di stampa o la stampante di rete. Una modifica locale non risolverebbe il problema.

## Strumenti citati
- `win_printer_list` — elenca le stampanti configurate
- `win_print_queue` — controlla i processi in attesa
- `win_cancel_print_jobs` — annulla i processi bloccati
- `win_restart_spooler` — riavvia lo spooler
- `win_ping` — verifica la connessione di rete alla stampante
- `shell_run` — esegue i comandi di pulizia manuale dello spooler

## Quando coinvolgere l'assistenza
Se nessun passaggio funziona:
- Prova a stampare da un altro PC per circoscrivere il problema.
- Per le stampanti aziendali, chiedi all'IT di controllare il server di stampa o le autorizzazioni di Active Directory.
- Per le stampanti datate, Windows potrebbe non supportare più il driver. Verifica sul sito del produttore.
