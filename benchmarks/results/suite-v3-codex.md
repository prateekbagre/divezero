| task | tier | expect | ok | total p50 | total p95 | first_effect p50 | model_calls avg | reflex served/attempts |
|---|---|---|---|---|---|---|---|---|
| open-notepad | launch | local | 3/3 | 37ms | 40ms | 0ms | 0.0 | 0/0 |
| notepad-type | type | local | 3/3 | 133ms | 133ms | 0ms | 0.0 | 0/0 |
| open-calculator | launch | local | 3/3 | 16ms | 16ms | 0ms | 0.0 | 0/0 |
| calculator-compute | multi-step | cloud | 1/3 | 20896ms | 33196ms | 0ms | 2.3 | 0/0 |
| calculator-equals | click | local | 3/3 | 71ms | 83ms | 0ms | 0.0 | 0/0 |
| open-explorer | launch | local | 3/3 | 22ms | 177ms | 0ms | 0.0 | 0/0 |
| explorer-navigate | multi-step | cloud | 3/3 | 40311ms | 57825ms | 3351ms | 3.3 | 0/0 |
| scroll-window | scroll | cloud | 0/3 | 21811ms | 34364ms | 0ms | 3.0 | 0/0 |
| conversational | conversational | local | 3/3 | 195ms | 244ms | 0ms | 0.0 | 0/0 |
| notepad-multiclause | multi-step | local | 3/3 | 1051ms | 1120ms | 991ms | 0.0 | 0/0 |
