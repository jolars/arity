### Measurement setup

- **arity**: `arity 0.32.0`
- **languageserver**: `languageserver 0.3.20; R 4.6.1; lintr 3.4.0`
- **ark**: `Ark 0.1.252; R version 4.6.1 (2026-06-24)`

<details>
<summary>Measurement details</summary>

- **Generated**: 2026-12-07T21:36:49.950727+00:00
- **Host**: Linux/x86_64, AMD Ryzen 7 8700G w/ Radeon 780M Graphics
- **Corpus**: tidyr v1.3.2 at `bfdfc359b90b5f1432eb9de21cd03d9c11893137`
- **Open buffers**: 5 files, 82999 bytes including benchmark bindings
- **Workload**: 3 fresh processes per server, 1000 edits per process
- **Warm requests**: 2 warmups and 20 measured rounds per target per process
- **Settling**: 5 seconds below 12% of one CPU core, sampled every 0.15 seconds

Opened files: `R/pivot-wide.R`, `R/separate-wider.R`, `R/pivot-long.R`, `R/import-standalone-types-check.R`, `R/chop.R`.

</details>

### Startup and workload

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">{"kind":"timing","points":[{"detail":"Median across fresh processes","document":"Initialize","tool":"arity","value":4.271999999999999},{"detail":"Median across fresh processes","document":"Initialize","tool":"languageserver","value":776.849},{"detail":"Median across fresh processes","document":"Initialize","tool":"ark","value":606.542},{"detail":"Median across fresh processes","document":"Workspace ready","tool":"arity","value":158.399},{"detail":"Median across fresh processes","document":"Workspace ready","tool":"languageserver","value":4511.4710000000005},{"detail":"Median across fresh processes","document":"Workspace ready","tool":"ark","value":624.9440000000001},{"detail":"Median across fresh processes","document":"Open files ready","tool":"arity","value":332.675},{"detail":"Median across fresh processes","document":"Open files ready","tool":"languageserver","value":1874.109},{"detail":"Median across fresh processes","document":"Open files ready","tool":"ark","value":101.659},{"detail":"Median across fresh processes","document":"Edit workload","tool":"arity","value":3115.156},{"detail":"Median across fresh processes","document":"Edit workload","tool":"languageserver","value":32158.735},{"detail":"Median across fresh processes","document":"Edit workload","tool":"ark","value":3786.282}],"value_title":"Median elapsed time (ms)"}</script>
<figcaption>Median elapsed time (ms) on a logarithmic scale. Hover a point for measurements and sample details.</figcaption>
</figure>
<details class="bench-table"><summary>Data table</summary>
<table>
<thead><tr><th>Measurement</th><th>Server</th><th>Median elapsed time (ms)</th><th>Details</th></tr></thead>
<tbody>
<tr><td>Initialize</td><td>arity</td><td>4.272</td><td>Median across fresh processes</td></tr>
<tr><td>Initialize</td><td>languageserver</td><td>776.849</td><td>Median across fresh processes</td></tr>
<tr><td>Initialize</td><td>ark</td><td>606.542</td><td>Median across fresh processes</td></tr>
<tr><td>Workspace ready</td><td>arity</td><td>158.399</td><td>Median across fresh processes</td></tr>
<tr><td>Workspace ready</td><td>languageserver</td><td>4511.471</td><td>Median across fresh processes</td></tr>
<tr><td>Workspace ready</td><td>ark</td><td>624.944</td><td>Median across fresh processes</td></tr>
<tr><td>Open files ready</td><td>arity</td><td>332.675</td><td>Median across fresh processes</td></tr>
<tr><td>Open files ready</td><td>languageserver</td><td>1874.109</td><td>Median across fresh processes</td></tr>
<tr><td>Open files ready</td><td>ark</td><td>101.659</td><td>Median across fresh processes</td></tr>
<tr><td>Edit workload</td><td>arity</td><td>3115.156</td><td>Median across fresh processes</td></tr>
<tr><td>Edit workload</td><td>languageserver</td><td>32158.735</td><td>Median across fresh processes</td></tr>
<tr><td>Edit workload</td><td>ark</td><td>3786.282</td><td>Median across fresh processes</td></tr>
</tbody>
</table>
</details>
</div>

### Request latency

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">{"kind":"timing","points":[{"detail":"p95: 0.641 ms; samples: 180; empty: 0; returned items: 66–120; result bytes: 14064–25473; stale responses: 0","document":"Document symbols","tool":"arity","value":0.408},{"detail":"p95: 0.583 ms; samples: 180; empty: 0; returned items: 6–17; result bytes: 1217–3477; stale responses: 0","document":"Document symbols","tool":"languageserver","value":0.488},{"detail":"p95: 0.612 ms; samples: 180; empty: 0; returned items: 6–18; result bytes: 2031–5186; stale responses: 0","document":"Document symbols","tool":"ark","value":0.455},{"detail":"p95: 0.396 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 224–224; stale responses: 0","document":"Hover","tool":"arity","value":0.294},{"detail":"p95: 6.922 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1880–1880; stale responses: 0","document":"Hover","tool":"languageserver","value":4.592},{"detail":"p95: 11.921 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1675–1675; stale responses: 0","document":"Hover","tool":"ark","value":11.115},{"detail":"p95: 0.106 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 0","document":"Go to definition","tool":"arity","value":0.065},{"detail":"p95: 1.383 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 0","document":"Go to definition","tool":"languageserver","value":1.017},{"detail":"p95: 0.285 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 273–273; stale responses: 0","document":"Go to definition","tool":"ark","value":0.097},{"detail":"p95: 0.109 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 333–333; stale responses: 0","document":"Find references","tool":"arity","value":0.073},{"detail":"p95: 3.893 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 333–333; stale responses: 0","document":"Find references","tool":"languageserver","value":2.361},{"detail":"p95: 0.369 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 333–333; stale responses: 0","document":"Find references","tool":"ark","value":0.199},{"detail":"p95: 0.085 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 316–316; stale responses: 0","document":"Rename","tool":"arity","value":0.055},{"detail":"p95: 2.944 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 316–316; stale responses: 0","document":"Rename","tool":"languageserver","value":2.417},{"detail":"p95: 0.218 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 316–316; stale responses: 0","document":"Rename","tool":"ark","value":0.184},{"detail":"p95: 0.096 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 341–341; stale responses: 0","document":"Completion","tool":"arity","value":0.068},{"detail":"p95: 5.608 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 498–498; stale responses: 0","document":"Completion","tool":"languageserver","value":4.579},{"detail":"p95: 27.051 ms; samples: 60; empty: 0; returned items: 2604–2604; result bytes: 710354–710354; stale responses: 0","document":"Completion","tool":"ark","value":23.693},{"detail":"p95: 3.783 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 448–448; stale responses: 0","document":"Signature help","tool":"arity","value":3.4},{"detail":"p95: 7.612 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 229–229; stale responses: 0","document":"Signature help","tool":"languageserver","value":6.479},{"detail":"p95: 27.756 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 459–459; stale responses: 0","document":"Signature help","tool":"ark","value":10.46},{"detail":"p95: 0.364 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 647–647; stale responses: 0","document":"Workspace symbols","tool":"arity","value":0.138},{"detail":"p95: 8.280 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 644–644; stale responses: 0","document":"Workspace symbols","tool":"languageserver","value":4.368},{"detail":"p95: 0.221 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 647–647; stale responses: 0","document":"Workspace symbols","tool":"ark","value":0.086},{"detail":"p95: 1.349 ms; samples: 60; empty: 0; returned items: 98–98; result bytes: 3237–3237; stale responses: 0","document":"Folding ranges","tool":"arity","value":1.103},{"detail":"p95: 0.583 ms; samples: 60; empty: 0; returned items: 96–96; result bytes: 4613–4613; stale responses: 0","document":"Folding ranges","tool":"languageserver","value":0.521},{"detail":"p95: 39.746 ms; samples: 60; empty: 0; returned items: 93–93; result bytes: 6380–6380; stale responses: 0","document":"Folding ranges","tool":"ark","value":39.056},{"detail":"p95: 2.395 ms; samples: 60; empty: 0; returned items: 68–68; result bytes: 12416–12416; stale responses: 0","document":"Project references","tool":"arity","value":1.982},{"detail":"p95: 2.786 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 167–167; stale responses: 0","document":"Project references","tool":"languageserver","value":2.308},{"detail":"p95: 2.871 ms; samples: 60; empty: 0; returned items: 65–65; result bytes: 11931–11931; stale responses: 0","document":"Project references","tool":"ark","value":2.45},{"detail":"p95: 3.560 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 0","document":"Edit to definition","tool":"arity","value":2.964},{"detail":"p95: 39.125 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 49","document":"Edit to definition","tool":"languageserver","value":29.653},{"detail":"p95: 4.168 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 273–273; stale responses: 0","document":"Edit to definition","tool":"ark","value":3.693}],"value_title":"Median latency (ms)"}</script>
<figcaption>Median latency (ms) on a logarithmic scale. Hover a point for measurements and sample details.</figcaption>
</figure>
<details class="bench-table"><summary>Data table</summary>
<table>
<thead><tr><th>Measurement</th><th>Server</th><th>Median latency (ms)</th><th>Details</th></tr></thead>
<tbody>
<tr><td>Document symbols</td><td>arity</td><td>0.408</td><td>p95: 0.641 ms; samples: 180; empty: 0; returned items: 66–120; result bytes: 14064–25473; stale responses: 0</td></tr>
<tr><td>Document symbols</td><td>languageserver</td><td>0.488</td><td>p95: 0.583 ms; samples: 180; empty: 0; returned items: 6–17; result bytes: 1217–3477; stale responses: 0</td></tr>
<tr><td>Document symbols</td><td>ark</td><td>0.455</td><td>p95: 0.612 ms; samples: 180; empty: 0; returned items: 6–18; result bytes: 2031–5186; stale responses: 0</td></tr>
<tr><td>Hover</td><td>arity</td><td>0.294</td><td>p95: 0.396 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 224–224; stale responses: 0</td></tr>
<tr><td>Hover</td><td>languageserver</td><td>4.592</td><td>p95: 6.922 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1880–1880; stale responses: 0</td></tr>
<tr><td>Hover</td><td>ark</td><td>11.115</td><td>p95: 11.921 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 1675–1675; stale responses: 0</td></tr>
<tr><td>Go to definition</td><td>arity</td><td>0.065</td><td>p95: 0.106 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 0</td></tr>
<tr><td>Go to definition</td><td>languageserver</td><td>1.017</td><td>p95: 1.383 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 0</td></tr>
<tr><td>Go to definition</td><td>ark</td><td>0.097</td><td>p95: 0.285 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 273–273; stale responses: 0</td></tr>
<tr><td>Find references</td><td>arity</td><td>0.073</td><td>p95: 0.109 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 333–333; stale responses: 0</td></tr>
<tr><td>Find references</td><td>languageserver</td><td>2.361</td><td>p95: 3.893 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 333–333; stale responses: 0</td></tr>
<tr><td>Find references</td><td>ark</td><td>0.199</td><td>p95: 0.369 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 333–333; stale responses: 0</td></tr>
<tr><td>Rename</td><td>arity</td><td>0.055</td><td>p95: 0.085 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 316–316; stale responses: 0</td></tr>
<tr><td>Rename</td><td>languageserver</td><td>2.417</td><td>p95: 2.944 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 316–316; stale responses: 0</td></tr>
<tr><td>Rename</td><td>ark</td><td>0.184</td><td>p95: 0.218 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 316–316; stale responses: 0</td></tr>
<tr><td>Completion</td><td>arity</td><td>0.068</td><td>p95: 0.096 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 341–341; stale responses: 0</td></tr>
<tr><td>Completion</td><td>languageserver</td><td>4.579</td><td>p95: 5.608 ms; samples: 60; empty: 0; returned items: 2–2; result bytes: 498–498; stale responses: 0</td></tr>
<tr><td>Completion</td><td>ark</td><td>23.693</td><td>p95: 27.051 ms; samples: 60; empty: 0; returned items: 2604–2604; result bytes: 710354–710354; stale responses: 0</td></tr>
<tr><td>Signature help</td><td>arity</td><td>3.400</td><td>p95: 3.783 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 448–448; stale responses: 0</td></tr>
<tr><td>Signature help</td><td>languageserver</td><td>6.479</td><td>p95: 7.612 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 229–229; stale responses: 0</td></tr>
<tr><td>Signature help</td><td>ark</td><td>10.460</td><td>p95: 27.756 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 459–459; stale responses: 0</td></tr>
<tr><td>Workspace symbols</td><td>arity</td><td>0.138</td><td>p95: 0.364 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 647–647; stale responses: 0</td></tr>
<tr><td>Workspace symbols</td><td>languageserver</td><td>4.368</td><td>p95: 8.280 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 644–644; stale responses: 0</td></tr>
<tr><td>Workspace symbols</td><td>ark</td><td>0.086</td><td>p95: 0.221 ms; samples: 60; empty: 0; returned items: 3–3; result bytes: 647–647; stale responses: 0</td></tr>
<tr><td>Folding ranges</td><td>arity</td><td>1.103</td><td>p95: 1.349 ms; samples: 60; empty: 0; returned items: 98–98; result bytes: 3237–3237; stale responses: 0</td></tr>
<tr><td>Folding ranges</td><td>languageserver</td><td>0.521</td><td>p95: 0.583 ms; samples: 60; empty: 0; returned items: 96–96; result bytes: 4613–4613; stale responses: 0</td></tr>
<tr><td>Folding ranges</td><td>ark</td><td>39.056</td><td>p95: 39.746 ms; samples: 60; empty: 0; returned items: 93–93; result bytes: 6380–6380; stale responses: 0</td></tr>
<tr><td>Project references</td><td>arity</td><td>1.982</td><td>p95: 2.395 ms; samples: 60; empty: 0; returned items: 68–68; result bytes: 12416–12416; stale responses: 0</td></tr>
<tr><td>Project references</td><td>languageserver</td><td>2.308</td><td>p95: 2.786 ms; samples: 60; empty: 0; returned items: 1–1; result bytes: 167–167; stale responses: 0</td></tr>
<tr><td>Project references</td><td>ark</td><td>2.450</td><td>p95: 2.871 ms; samples: 60; empty: 0; returned items: 65–65; result bytes: 11931–11931; stale responses: 0</td></tr>
<tr><td>Edit to definition</td><td>arity</td><td>2.964</td><td>p95: 3.560 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 0</td></tr>
<tr><td>Edit to definition</td><td>languageserver</td><td>29.653</td><td>p95: 39.125 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 165–165; stale responses: 49</td></tr>
<tr><td>Edit to definition</td><td>ark</td><td>3.693</td><td>p95: 4.168 ms; samples: 3000; empty: 0; returned items: 1–1; result bytes: 273–273; stale responses: 0</td></tr>
</tbody>
</table>
</details>
</div>

### Resident memory

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">{"kind":"bar","points":[{"detail":"PSS: 24.1 MiB; processes: 1","document":"Initialized","tool":"arity","value":25.6},{"detail":"PSS: 695.5 MiB; processes: 6","document":"Initialized","tool":"languageserver","value":797.3},{"detail":"PSS: 115.9 MiB; processes: 1","document":"Initialized","tool":"ark","value":119.2},{"detail":"PSS: 278.9 MiB; processes: 1","document":"Files open","tool":"arity","value":280.5},{"detail":"PSS: 986.3 MiB; processes: 7","document":"Files open","tool":"languageserver","value":1110.0},{"detail":"PSS: 119.7 MiB; processes: 1","document":"Files open","tool":"ark","value":123.0},{"detail":"PSS: 172.8 MiB; processes: 1","document":"After edits","tool":"arity","value":174.4},{"detail":"PSS: 1272.9 MiB; processes: 7","document":"After edits","tool":"languageserver","value":1396.3},{"detail":"PSS: 225.6 MiB; processes: 1","document":"After edits","tool":"ark","value":228.8},{"detail":"PSS: 314.5 MiB; processes: 2","document":"Sampled peak","tool":"arity","value":316.0},{"detail":"PSS: 1272.9 MiB; processes: 10","document":"Sampled peak","tool":"languageserver","value":1396.3},{"detail":"PSS: 225.6 MiB; processes: 2","document":"Sampled peak","tool":"ark","value":228.8}],"value_title":"Median RSS (MiB)"}</script>
<figcaption>Median RSS (MiB) at each session stage. Hover a bar for PSS and process counts.</figcaption>
</figure>
<details class="bench-table"><summary>Data table</summary>
<table>
<thead><tr><th>Measurement</th><th>Server</th><th>Median RSS (MiB)</th><th>Details</th></tr></thead>
<tbody>
<tr><td>Initialized</td><td>arity</td><td>25.600</td><td>PSS: 24.1 MiB; processes: 1</td></tr>
<tr><td>Initialized</td><td>languageserver</td><td>797.300</td><td>PSS: 695.5 MiB; processes: 6</td></tr>
<tr><td>Initialized</td><td>ark</td><td>119.200</td><td>PSS: 115.9 MiB; processes: 1</td></tr>
<tr><td>Files open</td><td>arity</td><td>280.500</td><td>PSS: 278.9 MiB; processes: 1</td></tr>
<tr><td>Files open</td><td>languageserver</td><td>1110.000</td><td>PSS: 986.3 MiB; processes: 7</td></tr>
<tr><td>Files open</td><td>ark</td><td>123.000</td><td>PSS: 119.7 MiB; processes: 1</td></tr>
<tr><td>After edits</td><td>arity</td><td>174.400</td><td>PSS: 172.8 MiB; processes: 1</td></tr>
<tr><td>After edits</td><td>languageserver</td><td>1396.300</td><td>PSS: 1272.9 MiB; processes: 7</td></tr>
<tr><td>After edits</td><td>ark</td><td>228.800</td><td>PSS: 225.6 MiB; processes: 1</td></tr>
<tr><td>Sampled peak</td><td>arity</td><td>316.000</td><td>PSS: 314.5 MiB; processes: 2</td></tr>
<tr><td>Sampled peak</td><td>languageserver</td><td>1396.300</td><td>PSS: 1272.9 MiB; processes: 10</td></tr>
<tr><td>Sampled peak</td><td>ark</td><td>228.800</td><td>PSS: 225.6 MiB; processes: 2</td></tr>
</tbody>
</table>
</details>
</div>
