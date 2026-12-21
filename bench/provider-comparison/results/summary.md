# Provider comparison

Queries: 4; max results: 5; language: en; keyless: true

| Provider | Requests | Hit@1 | Hit@3 | Hit@5 | MRR | Empty | Errors | p50 ms | p95 ms | Avg results |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| exa mcp | 4 | 0.0% | 0.0% | 0.0% | 0.000 | 4 | 0 | 22 | 242 | 0.00 |
| tavily | 4 | 0.0% | 0.0% | 0.0% | 0.000 | 0 | 0 | 122 | 201 | 5.00 |
| parallel mcp | 4 | 50.0% | 100.0% | 100.0% | 0.750 | 0 | 0 | 531 | 735 | 5.00 |
| firecrawl | 4 | 50.0% | 50.0% | 50.0% | 0.500 | 0 | 0 | 195 | 235 | 5.00 |
| keenable | 4 | 100.0% | 100.0% | 100.0% | 1.000 | 0 | 0 | 447 | 2140 | 5.00 |
| anysearch | 4 | 50.0% | 50.0% | 50.0% | 0.500 | 0 | 0 | 1809 | 2587 | 5.00 |
| you | 4 | 100.0% | 100.0% | 100.0% | 1.000 | 0 | 0 | 169 | 267 | 5.00 |
| bing | 4 | 25.0% | 25.0% | 25.0% | 0.250 | 2 | 0 | 313 | 465 | 2.50 |
| default | 4 | 0.0% | 0.0% | 0.0% | 0.000 | 0 | 0 | 142 | 408 | 5.00 |

Hit@k counts queries where an expected URL appeared in the first k results. MRR uses the reciprocal rank of the first expected URL; missing results contribute zero.
