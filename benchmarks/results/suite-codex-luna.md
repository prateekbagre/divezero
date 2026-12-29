| task | tier | expect | ok | total p50 | total p95 | first_effect p50 | model_calls avg | reflex served/attempts |
|---|---|---|---|---|---|---|---|---|
| open-notepad | launch | local | 3/3 | 35ms | 44ms | 0ms | 0.0 | 0/0 |
| notepad-type | type | local | 3/3 | 123ms | 128ms | 0ms | 0.0 | 0/0 |
| open-calculator | launch | local | 3/3 | 15ms | 16ms | 0ms | 0.0 | 0/0 |
| calculator-compute | multi-step | cloud | 3/3 | 2608ms | 2735ms | 0ms | 1.0 | 0/0 |
| calculator-equals | click | local | 3/3 | 72ms | 83ms | 0ms | 0.0 | 0/0 |
| open-explorer | launch | local | 3/3 | 18ms | 81ms | 0ms | 0.0 | 0/0 |
| explorer-navigate | multi-step | cloud | 3/3 | 2646ms | 58034ms | 3207ms | 1.7 | 0/0 |
| scroll-window | scroll | cloud | 3/3 | 807ms | 833ms | 0ms | 0.0 | 3/3 |
| conversational | conversational | cloud | 3/3 | 2858ms | 42885ms | 0ms | 1.0 | 0/0 |
| notepad-multiclause | multi-step | local | 3/3 | 1031ms | 1053ms | 970ms | 0.0 | 0/0 |
