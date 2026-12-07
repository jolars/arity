- **arity**: `0.32.0`
- **air**: `0.13.0`
- **styler**: `1.11.0`

<details>
<summary>Measurement details</summary>

- **backend**: hyperfine (min runs: 3)
- **host**: linux/x86_64, AMD Ryzen 7 8700G w/ Radeon 780M Graphics
- **generated**: 2026-12-07T21:23:40Z

</details>

### Single files

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"MASS/polr.R","tool":"arity","mean_ms":5.1004,"stddev_ms":0.9375,"min_ms":3.6581,"max_ms":12.9992},{"document":"MASS/polr.R","tool":"air","mean_ms":5.6677,"stddev_ms":0.4082,"min_ms":4.597,"max_ms":6.902},{"document":"MASS/polr.R","tool":"styler","mean_ms":2934.0521,"stddev_ms":11.0784,"min_ms":2923.5539,"max_ms":2945.6314},{"document":"tidyr/pivot-wide.R","tool":"arity","mean_ms":4.2834,"stddev_ms":0.7242,"min_ms":3.0902,"max_ms":8.8198},{"document":"tidyr/pivot-wide.R","tool":"air","mean_ms":4.0272,"stddev_ms":0.4215,"min_ms":2.9487,"max_ms":5.7561},{"document":"tidyr/pivot-wide.R","tool":"styler","mean_ms":1635.6844,"stddev_ms":2.7434,"min_ms":1632.8272,"max_ms":1638.2976},{"document":"small","tool":"arity","mean_ms":6.4485,"stddev_ms":0.8195,"min_ms":5.1372,"max_ms":10.619},{"document":"small","tool":"air","mean_ms":15.2397,"stddev_ms":0.541,"min_ms":14.178,"max_ms":16.8535},{"document":"small","tool":"styler","mean_ms":12542.6301,"stddev_ms":26.4459,"min_ms":12522.8467,"max_ms":12572.6675},{"document":"large","tool":"arity","mean_ms":42.3027,"stddev_ms":9.5685,"min_ms":36.4084,"max_ms":89.7234},{"document":"large","tool":"air","mean_ms":141.6321,"stddev_ms":1.0985,"min_ms":139.6978,"max_ms":144.0759}]</script>
<figcaption>Mean formatting time by file, including process startup.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>MASS/polr.R (19787 bytes, 534 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>5.1004</td><td>3.6581</td><td>12.9992</td></tr>
<tr><td>air</td><td>5.6677</td><td>4.5970</td><td>6.9020</td></tr>
<tr><td>styler</td><td>2934.0521</td><td>2923.5539</td><td>2945.6314</td></tr>
</tbody>
</table>
<h5>tidyr/pivot-wide.R (23349 bytes, 807 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>4.2834</td><td>3.0902</td><td>8.8198</td></tr>
<tr><td>air</td><td>4.0272</td><td>2.9487</td><td>5.7561</td></tr>
<tr><td>styler</td><td>1635.6844</td><td>1632.8272</td><td>1638.2976</td></tr>
</tbody>
</table>
<h5>small (148330 bytes, 10170 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>6.4485</td><td>5.1372</td><td>10.6190</td></tr>
<tr><td>air</td><td>15.2397</td><td>14.1780</td><td>16.8535</td></tr>
<tr><td>styler</td><td>12542.6301</td><td>12522.8467</td><td>12572.6675</td></tr>
</tbody>
</table>
<h5>large (1779960 bytes, 122040 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>42.3027</td><td>36.4084</td><td>89.7234</td></tr>
<tr><td>air</td><td>141.6321</td><td>139.6978</td><td>144.0759</td></tr>
</tbody>
</table>
</details>
</div>

### Projects

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"tidyr","tool":"arity","mean_ms":20.5448,"stddev_ms":0.5327,"min_ms":19.1339,"max_ms":21.8854},{"document":"tidyr","tool":"air","mean_ms":19.6774,"stddev_ms":0.7848,"min_ms":18.3241,"max_ms":22.0045},{"document":"MASS","tool":"arity","mean_ms":30.7639,"stddev_ms":0.5822,"min_ms":29.6377,"max_ms":33.0124},{"document":"MASS","tool":"air","mean_ms":34.1874,"stddev_ms":0.7914,"min_ms":32.9089,"max_ms":36.5719}]</script>
<figcaption>Mean time to check formatting in the R/ source trees of tidyr and MASS.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>tidyr (245685 bytes, 8774 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>20.5448</td><td>19.1339</td><td>21.8854</td></tr>
<tr><td>air</td><td>19.6774</td><td>18.3241</td><td>22.0045</td></tr>
</tbody>
</table>
<h5>MASS (214820 bytes, 5951 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>30.7639</td><td>29.6377</td><td>33.0124</td></tr>
<tr><td>air</td><td>34.1874</td><td>32.9089</td><td>36.5719</td></tr>
</tbody>
</table>
</details>
</div>
