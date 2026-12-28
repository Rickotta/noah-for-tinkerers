# Noah Portable Windows x64

## Implementation and acceptance order

1. Select the portable layout before Tauri creates WebView2. Keep the executable, fixed runtime, config and SQLite journal on the removable volume. Verify the installed launch still uses its existing paths. A missing runtime or unwritable drive must stop launch with a visible error.
2. Default to a new intervention per launch. Open an existing intervention explicitly and keep its journal, WebView profile and reports separate. Use the existing journal and provider selection. Collect credentials through a password field and keep them in process memory.
3. Register the diagnostic catalog in both editions. Keep the portable router focused on diagnostic operations and leave UAC decisions with the operator.
4. Discover programs deterministically and require SHA-256 approval before a native launch. Windows Job Objects manage process lifetime. Only typed diagnostic values cross the provider boundary.
5. Produce both Windows x64 distributions from the same binary. Ship a pinned official fixed runtime if redistribution and source verification succeed. Verify contents, hashes and startup on clean Windows 10 and Windows 11 hosts where available.

An approved native utility runs with the operator’s Windows permissions. Process lifetime controls do not isolate file, hardware or network access.

## Uso su Windows x64

1. Estrai tutta la cartella `Noah-Portable` su un'unità scrivibile. Avvia `Avvia-Noah.exe` con un doppio clic. Lascia il file `noah-portable.marker` accanto all'eseguibile.
2. Scegli il provider e inserisci la sua chiave nella schermata iniziale. La chiave viene tenuta in memoria per questo avvio o fino al cambio del provider. Non è necessario impostare variabili d'ambiente.
3. Chiedi una diagnosi oppure apri **Strumenti diagnostici** per controllare il catalogo, riaprire un intervento o cancellarne uno già chiuso.
4. Esci da Noah prima di scollegare l'unità. La modalità portatile usa il journal SQLite con scritture sincrone e blocco esclusivo. La rimozione durante una scrittura o un guasto del supporto possono comunque causare perdita di dati. Tieni una copia di riserva dell'unità e spazio libero sufficiente per WebView2 e SQLite.

Ogni avvio normale crea un intervento distinto in `Sessions/<UUID>`. Il journal, i dati WebView e `Reports/` sono separati per intervento. Per riaprire un intervento selezionalo esplicitamente. Il riavvio richiesto in quel caso riguarda solo l'app. Le preferenze di modello seguono l'intervento. Il catalogo degli strumenti e le impronte approvate sono condivisi localmente in `Config`. L'esportazione della chat scrive un file nel relativo `Reports`, anziché nella cartella Download del cliente.

Il pacchetto ufficiale contiene il runtime Microsoft WebView2 Fixed Version x64. La fonte e l'hash del CAB sono in `Runtime/SOURCE.txt`. Windows 10 richiede una cartella runtime scrivibile su NTFS e la possibilità di concedere i permessi di lettura previsti da Microsoft. Noah applica quei permessi alla sola cartella del runtime. Su Windows 11 il passaggio non è richiesto. Percorsi UNC o su unità di rete, sistemi a 32 bit e supporti in sola lettura restano fuori ambito. Verifica la compatibilità del supporto USB specifico prima dell'uso su un cliente.

## Catalogo e avvio dei programmi

Nella versione portatile, copia EXE e ZIP nella cartella `Tools` accanto
all'eseguibile di Noah. Nella versione installata, usa la cartella
`Tools` nella directory dati dell'app. Apri **Strumenti diagnostici**
per vedere il catalogo. Noah rileva i cambiamenti quando si apre la vista,
quando ritorna in primo piano e ogni 15 secondi mentre la vista è aperta.
Una ricerca dalla chat rilegge il catalogo. Sono inclusi i programmi nelle
sottocartelle entro i limiti di scansione.

Usa **Importa ZIP** o chiedi a Noah di importare l'archivio. Dopo conferma
Noah ricontrolla SHA-256, percorsi, collegamenti, nomi riservati e dimensioni
prima di estrarre sotto `Tools/Imported`. L'importazione lascia gli EXE
senza autorizzazione di esecuzione. Il catalogo non scarica programmi.
I limiti si configurano in `Config/zip-limits.json`. Le chiavi
`compressed_mib` ed `expanded_mib` valgono 64 e 512 per impostazione
predefinita. Il massimo impostabile è rispettivamente 256 e 2048 MiB.
Restano attivi i limiti di sicurezza su voci e rapporto di espansione.


Chiedi a Noah di scegliere un programma per una diagnosi oppure indica
il suo nome. L'AI può leggere nome, percorso relativo, descrizione e versione
quando disponibili. Senza profilo il programma viene avviato senza parametri,
nella sua directory. Noah chiede una conferma al primo avvio. Memorizza
in `Config` una ricevuta legata a SHA-256, percorso e profilo, condivisa
tra interventi. Il journal SQLite conserva l’esito di ogni avvio. Se cambia
l'EXE o il profilo, chiede una nuova conferma. La normale opzione
**Approva tutto** non si applica al catalogo.

### Profilo locale facoltativo

Per `Nome.exe`, crea `Nome.noah.json` nella stessa directory. Esempio con
argomenti da adattare alla documentazione ufficiale del programma.

```json
{
  "description": "Lettura di dati hardware",
  "version": "1.0",
  "cli": true,
  "args": ["--report", "diagnostica.txt"],
  "timeout_seconds": 60,
  "report": "diagnostica.txt",
  "elevated": false,
  "destructive": false
}
```

Ometti `args` se la documentazione non specifica una CLI. `cli: false`
lascia disponibile l'interfaccia grafica. Il campo facoltativo
`working_directory` indica una sottocartella dell'EXE. `report` indica un file TXT,
CSV, JSON, XML o HTML relativo alla directory di lavoro. Noah acquisisce il report
se è nuovo o è cambiato durante l'esecuzione. Per le CLI il timer predefinito è di 120 secondi. Le GUI attendono
la chiusura del gruppo di processi. Imposta `timeout_seconds` da 1 a
86400 per un limite esplicito, oppure 0 per attendere senza una scadenza. I profili elevati o
distruttivi richiedono conferma ogni volta.

Noah può consultare documenti TXT e Markdown inclusi nella cartella
dell'utility. Dalla chat può salvare, dopo conferma, una bozza
`Nome.noah-proposal.json` con i flag letterali trovati nel documento.
La bozza è inattiva. Per opzioni senza valori, chiedi di attivarla dalla
chat. Noah mostra percorso, opzioni e SHA-256 prima della conferma. Il
profilo attivato è legato all'immagine verificata e richiede conferma
a ogni avvio. Per opzioni con valori, verifica la documentazione e
prepara manualmente `Nome.noah.json`. Un profilo attivo esistente
richiede revisione locale prima di essere sostituito.

### UAC, risultati e limiti

Per un profilo con `elevated: true`, Noah chiede una conferma separata
e apre il prompt UAC di Windows tramite un helper dedicato. L'app
principale resta aperta e prosegue con il token in uso. Il programma
elevato riceve lo stesso ambiente esplicito senza chiavi API e resta
nel Job Object dell'helper. Se un programma senza profilo elevato
restituisce l'errore Windows 740, Noah segnala la necessità di un
profilo esplicito. Un rifiuto del prompt interrompe l'avvio.

L'avvio restituisce un ID di lavoro. Puoi usare la chat mentre un programma
GUI resta aperto. Chiedi lo stato o l'annullamento del lavoro nella
stessa sessione. Timeout e annullamento chiudono il Job Object.
Stdout, stderr e report restano in
`Reports/session-<hash>/diagnostic-<id>/`. Il troncamento dell'output
lascia proseguire il processo. Noah aspetta anche i figli del launcher.

Noah analizza localmente TXT, CSV, JSON, XML e HTML. La chat riceve
misure tipizzate, numeri di riga o campo e pagine su richiesta. I
nominativi, i seriali e il testo grezzo restano locali. Il risultato
distingue avvio, esito del processo, acquisizione e conclusione
diagnostica. Per configurare il consumo consulta il
[budget diagnostico](ROADMAP.md#budget-diagnostico).

Le utility native possono accedere ai file, ai dispositivi e alla rete
con i diritti del loro account. L'approvazione copre l'EXE e il profilo.
Usa pacchetti di provenienza verificata e rivedi i parametri prima di
abilitare un nuovo profilo.

### Collaudo

`scripts/test-portable-runner.ps1` compila e prova fixture Windows x64 per
avvio CLI e GUI, argomenti Unicode, redirect, report, timeout, annullamento,
processi figli e ambiente senza credenziali. Richiede Rust MSVC, Visual
Studio Build Tools, Windows SDK e gli asset frontend. La prova UAC per
`ERROR_ELEVATION_REQUIRED` avviene quando il test parte con token standard.
Il workflow di prerelease esegue questi test prima di creare i pacchetti.
Il test aggiuntivo `scripts/test-diagnostic-uac.ps1` verifica il passaggio
via `runas` sulla build compilata. Da un account standard, usa
`-AllowPrompt` per accettare il prompt quando richiesto. Per provare il
rifiuto, ripeti con `-AllowPrompt -ExpectDenial` e scegli **No**.

La [matrice di accettazione](ROADMAP.md#p6--collaudo-su-pc-windows) distingue
le fixture dai controlli sul campo. Rimangono da eseguire le prove fisiche su Windows 10 e 11 x64 e su USB NTFS
ed exFAT, i requisiti dei driver delle singole utility e l'uso dei provider
con chiavi reali. Lo ZIP contiene il runtime WebView2 Fixed Version.
L'edizione installabile conserva l'installer WebView2 offline.

### Prerelease `b43376c6dd68`

Su Windows Server 2025 x64 sono passati nove test nativi con fixture e dati
sintetici, 27 test frontend e un test separato della chat con Mistral Nano
e Flash simulati. Il collaudo ha avviato entrambi i tipi di eseguibile,
verificato la raccolta dei risultati e avviato lo ZIP estratto in un percorso
con spazi e Unicode. Su Linux sono passati 275 test Rust, con due fallimenti
già presenti in `test_builtin_playbooks_not_stale` e
`test_reload_picks_up_new_playbooks`.

Entrambi i pacchetti scaricati corrispondono ai checksum pubblicati. Gli
eseguibili sono x64 e contengono il commit completo della build. Lo ZIP
include WebView2 Fixed Version `159.0.4402.72`. L'installer NSIS contiene
l'installer WebView2 offline. [Log Windows](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52369346108)

[ZIP portatile](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-b43376c6dd68/Noah-Portable-Windows-x64.zip) ·
[Installer offline](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-b43376c6dd68/Noah-Trial-Windows-x64-setup.exe) ·
[Checksum SHA-256](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-b43376c6dd68/SHA256SUMS.txt)

### Prerelease `80de16f97823`

Su Windows Server 2025 x64 sono passati 14 test nativi con fixture e dati
sintetici, 28 test frontend e un test separato della chat con Nano e Flash
simulati. La verifica UAC ha respinto una richiesta alterata e ha eseguito
la fixture tramite `ShellExecuteExW` con verbo `runas`, catturando i
risultati senza passare la credenziale sintetica al programma. Il runner
partiva da un token amministrativo. Il prompt interattivo su un client
con account standard resta da collaudare.

Lo ZIP estratto si è avviato da un percorso con spazi e Unicode. Entrambi
i file scaricati corrispondono ai checksum SHA-256 pubblicati e incorporano
il commit atteso. Su Linux sono passati 277 test Rust, con i due fallimenti
preesistenti nei playbook. [Log Windows](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52379535030)

[ZIP portatile](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-80de16f97823/Noah-Portable-Windows-x64.zip) ·
[Installer offline](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-80de16f97823/Noah-Trial-Windows-x64-setup.exe) ·
[Checksum SHA-256](https://github.com/Rickotta/noah-for-tinkerers/releases/download/windows-trial-80de16f97823/SHA256SUMS.txt)
