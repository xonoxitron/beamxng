# BeamXNG Integration Examples

## Table of Contents
- [Ollama + Open WebUI](#ollama--open-webui)
- [LM Studio](#lm-studio)
- [MCP Server](#mcp-server)
- [Python](#python)
- [Node.js](#nodejs)
- [Curl](#curl)
- [Advanced Usage](#advanced-usage)
- [Troubleshooting](#troubleshooting)

## Ollama + Open WebUI

### Step 1: Start BeamXNG
```bash
./beamxng
```

### Step 2: Configure Open WebUI
1. Open Open WebUI settings
2. Navigate to: **Admin Panel → Settings → Web Search**
3. Set SearXNG URL: `http://localhost:8080`
4. Save settings

### Step 3: Use Web Search
Enable web search toggle in any chat conversation. Both `GET /search` and `POST /search` are supported seamlessly.

---

## LM Studio

### Configuration
1. Open LM Studio
2. Go to: **Developer → Tools**
3. Add new tool: Web Search
4. Configure endpoint: `http://localhost:8080/search`
5. Parameters:
   ```json
   {
     "q": "{query}",
     "format": "json"
   }
   ```

---

## MCP Server

### Claude Desktop Configuration

Edit `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "searxng": {
      "command": "npx",
      "args": ["-y", "mcp-searxng"],
      "env": {
        "SEARXNG_URL": "http://localhost:8080"
      }
    }
  }
}
```

### Other MCP Clients

```json
{
  "SEARXNG_URL": "http://localhost:8080"
}
```

---

## Python

### Basic Search
```python
import requests

def search(query: str, **params) -> dict:
    """Search using BeamXNG gateway"""
    params["q"] = query
    params.setdefault("format", "json")

    response = requests.get("http://localhost:8080/search", params=params, timeout=30)
    response.raise_for_status()
    return response.json()

results = search("rust programming", categories="general,it")
for result in results.get("results", []):
    print(f"{result.get('title')}: {result.get('url')}")
```

### Async Search
```python
import aiohttp
import asyncio

async def async_search(query: str, **params) -> dict:
    """Async search using BeamXNG"""
    params["q"] = query
    params.setdefault("format", "json")

    async with aiohttp.ClientSession() as session:
        async with session.get("http://localhost:8080/search", params=params) as response:
            response.raise_for_status()
            return await response.json()

results = asyncio.run(async_search("machine learning"))
```

### LangChain Integration
```python
from langchain.tools import Tool
import requests

def searxng_search(query: str) -> str:
    """Search wrapper for LangChain"""
    response = requests.get(
        "http://localhost:8080/search",
        params={"q": query, "format": "json"},
        timeout=30,
    )
    response.raise_for_status()
    results = response.json().get("results", [])
    return "\n".join(
        f"{r.get('title', '')}: {r.get('content', '')[:200]}..."
        for r in results[:5]
    )

search_tool = Tool(
    name="Web Search",
    description="Search the web for current information",
    func=searxng_search,
)
```

---

## Node.js

### Basic Search
```javascript
const axios = require('axios');

async function search(query, params = {}) {
  const response = await axios.get('http://localhost:8080/search', {
    params: {
      q: query,
      format: 'json',
      ...params,
    },
  });
  return response.data;
}

search('artificial intelligence news', {
  categories: 'general,science',
  language: 'en',
}).then((results) => {
  (results.results || []).forEach((r) => {
    console.log(`${r.title}: ${r.url}`);
  });
});
```

### Express.js Middleware
```javascript
const express = require('express');
const axios = require('axios');

const app = express();

app.get('/api/search', async (req, res) => {
  try {
    const response = await axios.get('http://localhost:8080/search', {
      params: req.query,
    });
    res.json(response.data);
  } catch (error) {
    const status = error.response?.status || 503;
    res.status(status).json(error.response?.data || { error: 'search_failed' });
  }
});

app.listen(3000);
```

---

## Curl

### Basic Search (`GET` & `POST`)
```bash
curl "http://localhost:8080/search?q=rust+programming&format=json"

# Form-urlencoded POST
curl -X POST "http://localhost:8080/search" -d "q=rust+programming&format=json&language=en"
```

### With Extra SearXNG Parameters
```bash
curl "http://localhost:8080/search?q=machine+learning&format=json&categories=science&engines=google,duckduckgo&language=en&time_range=month&safesearch=1"
```

### Non-JSON Formats (`html`, `csv`, `rss`)
```bash
curl "http://localhost:8080/search?q=rust&format=csv"
curl "http://localhost:8080/search?q=rust&format=rss"
```

### Pretty Print & Extract URLs
```bash
curl -s "http://localhost:8080/search?q=rust&format=json" | jq '.'
curl -s "http://localhost:8080/search?q=rust&format=json" | jq -r '.results[].url'
```

### Health, Instances & Metrics
```bash
curl "http://localhost:8080/health" | jq '.'
curl "http://localhost:8080/instances" | jq '.'
curl "http://localhost:8080/metrics"
```

---

## Advanced Usage

### Load Balancing Strategies
```bash
BEAMXNG_STRATEGY=roundrobin BEAMXNG_PORT=8080 ./beamxng &
BEAMXNG_STRATEGY=latency BEAMXNG_PORT=8081 ./beamxng &
BEAMXNG_STRATEGY=random BEAMXNG_PORT=8082 ./beamxng &
```

### Custom / Private SearXNG Instances
```bash
# Private instances only (disables public searx.space discovery)
BEAMXNG_INSTANCES="http://127.0.0.1:8888,https://searx.example.com" ./beamxng

# Hybrid: private instances + public searx.space fallback
BEAMXNG_INSTANCES="http://127.0.0.1:8888" BEAMXNG_DISCOVER_PUBLIC=true ./beamxng
```

### Speculative Hedging & Cache Control
```bash
# Fire a backup search on a second instance if the primary takes > 800ms
BEAMXNG_HEDGE_DELAY_MS=800 ./beamxng

# Disable response caching globally
BEAMXNG_CACHE_TTL_SECS=0 ./beamxng

# Bypass cache for a single request
curl -H "Cache-Control: no-cache" "http://localhost:8080/search?q=live+news&format=json"
```

### Custom Port, Interface & CORS
```bash
BEAMXNG_ADDR=0.0.0.0 BEAMXNG_PORT=3000 BEAMXNG_CORS_ORIGIN="http://localhost:3000" ./beamxng
```

---

## Troubleshooting

```bash
# Check gateway health
curl -i http://localhost:8080/health

# Count healthy instances
curl -s http://localhost:8080/instances | jq 'length'

# Inspect cache & retry metrics
curl -s http://localhost:8080/metrics

# Enable debug logging
RUST_LOG=beamxng=debug ./beamxng
```
