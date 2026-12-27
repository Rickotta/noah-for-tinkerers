---
name: windows-update-troubleshooting
description: Diagnostica gli aggiornamenti di Windows bloccati, le installazioni non riuscite e gli errori del servizio
platform: windows
last_reviewed: 2026-03-04
author: noah-team
source: bundled
emoji: 🔄
---

# Risoluzione dei problemi di Windows Update

## Quando si applica
Windows Update è bloccato, un aggiornamento non si installa, compare un codice di errore, il sistema è lento dopo un aggiornamento o un riavvio in sospeso non si completa.

## Controllo rapido
Usa `shell_run` con `powershell -Command "Get-WindowsUpdate -ErrorAction SilentlyContinue; Get-HotFix | Sort-Object InstalledOn -Descending | Select-Object -First 5"` per vedere gli aggiornamenti recenti.
- Se gli ultimi aggiornamenti risultano installati, il problema potrebbe riguardarne uno specifico. Chiedi il codice di errore.
- Se non ci sono aggiornamenti recenti, il servizio potrebbe essere bloccato. Prosegui con la procedura.

Controlla anche `win_disk_usage`. Windows Update richiede 10–20 GB liberi.

## Procedura standard (segui l'ordine)

### 1. Verifica se è in sospeso un riavvio
Usa `shell_run` con `powershell -Command "Test-Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired'"`.
- Se il risultato è `True`, un aggiornamento precedente è in attesa di riavvio. Riavvia prima il PC e verifica se il problema persiste.
- Un riavvio in sospeso può bloccare nuovi aggiornamenti ed è la causa più frequente di mancata installazione.

### 2. Riavvia i servizi di Windows Update
Usa `win_restart_service` per `wuauserv` (Windows Update).
Riavvia i servizi collegati con `shell_run`:
```
net stop bits && net start bits
net stop cryptSvc && net start cryptSvc
```
- `wuauserv` — servizio di aggiornamento
- `bits` — Servizio trasferimento intelligente in background (scarica gli aggiornamenti)
- `cryptSvc` — Servizi di crittografia (verifica le firme degli aggiornamenti)

Il riavvio dei tre servizi risolve gran parte degli errori temporanei.

### 3. Svuota la cache degli aggiornamenti
Se il riavvio dei servizi non ha aiutato, azzera i file memorizzati nella cache con `shell_run`:
```
net stop wuauserv && net stop bits
ren C:\Windows\SoftwareDistribution SoftwareDistribution.old
ren C:\Windows\System32\catroot2 catroot2.old
net start wuauserv && net start bits
```
Windows scaricherà di nuovo gli aggiornamenti. Le vecchie cartelle si possono eliminare dopo aver verificato che gli aggiornamenti riescano.

### 4. Esegui lo strumento di risoluzione dei problemi di Windows Update
Usa `shell_run` con `powershell -Command "Get-TroubleshootingPack -Path 'C:\Windows\diagnostics\system\WindowsUpdate' | Invoke-TroubleshootingPack -Unattended"`.
Lo strumento Microsoft ripristina i componenti dell'aggiornamento e corregge automaticamente i problemi comuni.

### 5. Ripara con DISM e SFC
Se gli aggiornamenti continuano a non riuscire, l'immagine del sistema potrebbe essere danneggiata.
Usa `shell_run` con:
```
DISM /Online /Cleanup-Image /RestoreHealth
sfc /scannow
```
- DISM ripara l'archivio dei componenti di Windows e scarica le copie integre da Windows Update.
- SFC ripara i file di sistema protetti usando l'archivio dei componenti.
- Esegui prima DISM e poi SFC. L'ordine è importante.
- DISM può richiedere 15–30 minuti. Avvisa l'utente.

> I passaggi da 1 a 3 risolvono circa l'80% dei problemi di Windows Update. La causa più frequente è un riavvio in sospeso che blocca nuovi aggiornamenti.

## Avvertenze
- **Codice 0x80070057:** parametro non valido, spesso per una cache degli aggiornamenti danneggiata. Prova il passaggio 3.
- **Codice 0x800f081f:** file di origine assenti. DISM non riesce a scaricare i file di riparazione. Con una ISO di Windows montata, prova `DISM /Online /Cleanup-Image /RestoreHealth /Source:C:\path\to\mounted\iso\sources\install.wim`.
- **Aggiornamenti gestiti dall'organizzazione:** i criteri di gruppo o il sistema MDM controllano gli aggiornamenti. Contatta l'IT invece di modificare i criteri locali.
- **Aggiornamenti bloccati da una connessione a consumo:** Windows evita i download di grandi dimensioni su queste connessioni. Controlla l'impostazione della rete attiva in Impostazioni → Rete e Internet.
- **Ciclo di aggiornamento (installa → riavvia → installa di nuovo):** Windows riprova un aggiornamento non riuscito. Nascondi l'aggiornamento specifico con `powershell -Command "Hide-WindowsUpdate -KBArticleID 'KBXXXXXXX'"` oppure rimuovilo da Impostazioni → Cronologia aggiornamenti → Disinstalla aggiornamenti.

## Segnali utili
- **«Fermo alla stessa percentuale da ore»:** se il download o l'installazione sono ancora in corso, attendi fino a due ore. Se è davvero bloccato, forza il riavvio e riprova. Usa il passaggio 3 per pulire la cache.
- **Schermata blu dopo l'aggiornamento:** avvia in modalità provvisoria (tieni premuto Maiusc e scegli Riavvia), quindi disinstalla l'aggiornamento problematico da Impostazioni → Ripristino → Avvio avanzato.
- **Spazio insufficiente:** usa `win_disk_usage`. Rimuovi i file temporanei con `win_clear_caches`. Windows Update richiede 10–20 GB liberi.
- **Aggiornamenti disabilitati dall'amministratore:** usa `win_service_list` per verificare `wuauserv`. Se è disabilitato, potrebbe dipendere da un criterio. Contatta l'IT.
- **Errore di un KB specifico:** cerca il codice. Microsoft documenta soluzioni specifiche per molti errori di aggiornamento.

## Strumenti citati
- `shell_run` — esegue comandi PowerShell e cmd per la gestione degli aggiornamenti
- `win_restart_service` — riavvia Windows Update e i servizi collegati
- `win_disk_usage` — controlla lo spazio disponibile
- `win_service_list` — controlla lo stato di Windows Update
- `win_clear_caches` — rimuove i file temporanei per liberare spazio
- `win_system_info` — verifica versione e build di Windows

## Quando coinvolgere l'assistenza
Se nessun passaggio funziona:
- Scarica manualmente l'aggiornamento dal Catalogo Microsoft Update (https://catalog.update.microsoft.com) e installalo con `wusa.exe`.
- Per gli aggiornamenti delle funzionalità (ad esempio da 23H2 a 24H2), scarica da Microsoft l'Assistente per l'installazione o Media Creation Tool.
- Nei PC gestiti, WSUS o SCCM potrebbero bloccare gli aggiornamenti. Contatta l'amministratore IT.
- Se dopo gli aggiornamenti persistono schermate blu, può servire un ripristino del sistema o un'installazione di riparazione di Windows.
