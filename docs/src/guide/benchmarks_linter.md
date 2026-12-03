- **arity**: `0.31.0`
- **jarl**: `0.7.1`
- **lintr**: `3.4.0`

<details>
<summary>Measurement details</summary>

- **backend**: hyperfine (min runs: 3)
- **host**: linux/x86_64, AMD Ryzen 9 7900 12-Core Processor
- **generated**: 2026-11-25T07:11:56Z

</details>

### Single files

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"MASS/polr.R","tool":"arity","mean_ms":62.7485,"stddev_ms":2.8875,"min_ms":58.7037,"max_ms":71.0253},{"document":"MASS/polr.R","tool":"jarl","mean_ms":15.2939,"stddev_ms":0.9333,"min_ms":13.8285,"max_ms":19.9717},{"document":"MASS/polr.R","tool":"lintr","mean_ms":836.7808,"stddev_ms":40.9953,"min_ms":813.0816,"max_ms":884.118},{"document":"tidyr/pivot-wide.R","tool":"arity","mean_ms":46.2487,"stddev_ms":2.1534,"min_ms":43.4309,"max_ms":51.872},{"document":"tidyr/pivot-wide.R","tool":"jarl","mean_ms":12.5729,"stddev_ms":0.7347,"min_ms":11.1225,"max_ms":14.9984},{"document":"tidyr/pivot-wide.R","tool":"lintr","mean_ms":754.4522,"stddev_ms":2.7409,"min_ms":751.9923,"max_ms":757.4068},{"document":"small","tool":"arity","mean_ms":115.8899,"stddev_ms":2.3816,"min_ms":112.6254,"max_ms":122.4819},{"document":"small","tool":"jarl","mean_ms":26.5493,"stddev_ms":0.8713,"min_ms":25.3481,"max_ms":29.1048},{"document":"small","tool":"lintr","mean_ms":7338.657,"stddev_ms":44.3214,"min_ms":7305.3569,"max_ms":7388.9629},{"document":"large","tool":"arity","mean_ms":11477.3402,"stddev_ms":203.0556,"min_ms":11357.9114,"max_ms":11711.7949},{"document":"large","tool":"jarl","mean_ms":802.2347,"stddev_ms":2.6697,"min_ms":799.4166,"max_ms":804.726}]</script>
<figcaption>Mean linting time by file, including process startup.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>MASS/polr.R (19787 bytes, 534 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>62.7485</td><td>58.7037</td><td>71.0253</td></tr>
<tr><td>jarl</td><td>15.2939</td><td>13.8285</td><td>19.9717</td></tr>
<tr><td>lintr</td><td>836.7808</td><td>813.0816</td><td>884.1180</td></tr>
</tbody>
</table>
<h5>tidyr/pivot-wide.R (23349 bytes, 807 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>46.2487</td><td>43.4309</td><td>51.8720</td></tr>
<tr><td>jarl</td><td>12.5729</td><td>11.1225</td><td>14.9984</td></tr>
<tr><td>lintr</td><td>754.4522</td><td>751.9923</td><td>757.4068</td></tr>
</tbody>
</table>
<h5>small (148330 bytes, 10170 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>115.8899</td><td>112.6254</td><td>122.4819</td></tr>
<tr><td>jarl</td><td>26.5493</td><td>25.3481</td><td>29.1048</td></tr>
<tr><td>lintr</td><td>7338.6570</td><td>7305.3569</td><td>7388.9629</td></tr>
</tbody>
</table>
<h5>large (1779960 bytes, 122040 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>11477.3402</td><td>11357.9114</td><td>11711.7949</td></tr>
<tr><td>jarl</td><td>802.2347</td><td>799.4166</td><td>804.7260</td></tr>
</tbody>
</table>
</details>
</div>

### Projects

<div class="bench-chart-block">
<figure class="bench-figure">
<div class="bench-chart"></div>
<script type="application/json" class="bench-data">[{"document":"tidyr","tool":"arity","mean_ms":49.1694,"stddev_ms":1.5958,"min_ms":45.1694,"max_ms":51.9856},{"document":"tidyr","tool":"jarl","mean_ms":14.0102,"stddev_ms":0.6323,"min_ms":12.4196,"max_ms":15.6445},{"document":"tidyr","tool":"lintr","mean_ms":7178.4927,"stddev_ms":134.3254,"min_ms":7027.6252,"max_ms":7285.1122},{"document":"MASS","tool":"arity","mean_ms":65.9216,"stddev_ms":2.2593,"min_ms":61.4211,"max_ms":71.3542},{"document":"MASS","tool":"jarl","mean_ms":18.9814,"stddev_ms":0.9256,"min_ms":17.1902,"max_ms":21.4288},{"document":"MASS","tool":"lintr","mean_ms":6837.9611,"stddev_ms":51.4358,"min_ms":6790.6173,"max_ms":6892.6904}]</script>
<figcaption>Mean time to lint the R/ source trees of tidyr and MASS.</figcaption>
</figure>
<noscript>Enable JavaScript for the interactive chart; the data table below has the same numbers.</noscript>
<details class="bench-table">
<summary>Data table</summary>
<h5>tidyr (245685 bytes, 8774 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>49.1694</td><td>45.1694</td><td>51.9856</td></tr>
<tr><td>jarl</td><td>14.0102</td><td>12.4196</td><td>15.6445</td></tr>
<tr><td>lintr</td><td>7178.4927</td><td>7027.6252</td><td>7285.1122</td></tr>
</tbody>
</table>
<h5>MASS (214820 bytes, 5951 lines)</h5>
<table>
<thead><tr><th>Tool</th><th>Mean (ms)</th><th>Min (ms)</th><th>Max (ms)</th></tr></thead>
<tbody>
<tr><td>arity</td><td>65.9216</td><td>61.4211</td><td>71.3542</td></tr>
<tr><td>jarl</td><td>18.9814</td><td>17.1902</td><td>21.4288</td></tr>
<tr><td>lintr</td><td>6837.9611</td><td>6790.6173</td><td>6892.6904</td></tr>
</tbody>
</table>
</details>
</div>
