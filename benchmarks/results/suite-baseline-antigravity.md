| task | tier | expect | ok | total p50 | total p95 | first_effect p50 | model_calls avg | reflex served/attempts |
|---|---|---|---|---|---|---|---|---|
| open-notepad | launch | local | 3/3 | 34ms | 38ms | 0ms | 0.0 | 0/0 |
| notepad-type | type | local | 3/3 | 14143ms | 18201ms | 7017ms | 4.0 | 0/0 |
| open-calculator | launch | local | 3/3 | 16ms | 18ms | 0ms | 0.0 | 0/0 |
| calculator-compute | multi-step | cloud | 3/3 | 3730ms | 8092ms | 0ms | 1.0 | 0/0 |
| calculator-equals | click | local | 3/3 | 64ms | 64ms | 0ms | 0.0 | 0/0 |
| open-explorer | launch | local | 3/3 | 18ms | 20ms | 0ms | 0.0 | 0/0 |
| explorer-navigate | multi-step | cloud | 3/3 | 3354ms | 3574ms | 0ms | 1.0 | 0/0 |
| scroll-window | scroll | cloud | 3/3 | 771ms | 773ms | 0ms | 0.0 | 3/3 |
| conversational | conversational | cloud | 3/3 | 2988ms | 3805ms | 0ms | 1.0 | 0/0 |
| notepad-multiclause | multi-step | cloud | 3/3 | 8383ms | 13645ms | 886ms | 2.3 | 0/0 |
