| task | tier | expect | ok | total p50 | total p95 | first_effect p50 | model_calls avg | reflex served/attempts |
|---|---|---|---|---|---|---|---|---|
| open-notepad | launch | local | 3/3 | 30ms | 34ms | 0ms | 0.0 | 0/0 |
| notepad-type | type | local | 3/3 | 134ms | 157ms | 0ms | 0.0 | 0/0 |
| open-calculator | launch | local | 3/3 | 15ms | 16ms | 0ms | 0.0 | 0/0 |
| calculator-compute | multi-step | cloud | 3/3 | 3159ms | 3221ms | 0ms | 1.0 | 0/0 |
| calculator-equals | click | local | 3/3 | 67ms | 70ms | 0ms | 0.0 | 0/0 |
| open-explorer | launch | local | 3/3 | 18ms | 21ms | 0ms | 0.0 | 0/0 |
| explorer-navigate | multi-step | cloud | 3/3 | 4011ms | 4119ms | 0ms | 1.0 | 0/0 |
| scroll-window | scroll | cloud | 3/3 | 863ms | 877ms | 0ms | 0.0 | 3/3 |
| conversational | conversational | cloud | 3/3 | 4132ms | 4298ms | 0ms | 1.0 | 0/0 |
| notepad-multiclause | multi-step | local | 3/3 | 968ms | 998ms | 907ms | 0.0 | 0/0 |
