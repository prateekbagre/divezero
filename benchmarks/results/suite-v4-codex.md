| task | tier | expect | ok | total p50 | total p95 | first_effect p50 | model_calls avg | reflex served/attempts |
|---|---|---|---|---|---|---|---|---|
| open-notepad | launch | local | 3/3 | 40ms | 43ms | 0ms | 0.0 | 0/0 |
| notepad-type | type | local | 3/3 | 113ms | 120ms | 0ms | 0.0 | 0/0 |
| open-calculator | launch | local | 3/3 | 15ms | 16ms | 0ms | 0.0 | 0/0 |
| calculator-compute | multi-step | cloud | 3/3 | 3182ms | 44340ms | 0ms | 1.7 | 0/0 |
| calculator-equals | click | local | 3/3 | 75ms | 77ms | 0ms | 0.0 | 0/0 |
| open-explorer | launch | local | 3/3 | 16ms | 17ms | 0ms | 0.0 | 0/0 |
| explorer-navigate | multi-step | cloud | 3/3 | 2620ms | 2950ms | 0ms | 1.0 | 0/0 |
| open-long-page | launch | local | 3/3 | 28ms | 31ms | 0ms | 0.0 | 0/0 |
| scroll-window | scroll | local | 1/3 | 20602ms | 36033ms | 0ms | 3.0 | 0/0 |
| conversational | conversational | local | 3/3 | 158ms | 166ms | 0ms | 0.0 | 0/0 |
| notepad-multiclause | multi-step | local | 3/3 | 939ms | 975ms | 879ms | 0.0 | 0/0 |
