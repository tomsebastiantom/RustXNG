# Provider comparison

Queries: 8; max results: 5; language: en; keyless: true

| Provider | Requests | Hit@1 | Hit@3 | Hit@5 | MRR | Empty | Errors | p50 ms | p95 ms | Avg results |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| default | 8 | 75.0% | 87.5% | 87.5% | 0.792 | 0 | 0 | 356 | 2450 | 5.00 |

Hit@k counts queries where an expected URL appeared in the first k results. MRR uses the reciprocal rank of the first expected URL; missing results contribute zero.
