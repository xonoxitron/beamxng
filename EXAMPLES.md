# BeamXNG Integration Examples

## Table of Contents
- [Ollama + Open WebUI](#ollama--open-webui)
- [LM Studio](#lm-studio)
- [MCP Server](#mcp-server)
- [Python](#python)
- [Node.js](#nodejs)
- [Curl](#curl)

## Ollama + Open WebUI

### Step 1: Start BeamXNG
```bash
./beamxng
```

### Step 2: Configure Open WebUI
1. Open Open WebUI settings
2. Navigate to: Admin Panel → Settings → Web Search
3. Set SearXNG URL: `http://localhost:8080`
4. Save settings

### Step 3: Use Web Search
Enable web search toggle in any chat conversation.

---

## LM Studio

### Configuration
1. Open LM Studio
2. Go to: Developer → Tools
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
    params['q'] = query
    params.setdefault('format', 'json')
    
    response = requests.get(
        "http://localhost:8080/search",
        params=params
    )
    response.raise_for_status()
    return response.json()

# Example usage
results = search("rust programming", categories="general,it")
for result in results.get('results', []):
    print(f"{result['title']}: {result['url']}")
```

### Async Search
```python
import aiohttp
import asyncio

async def async_search(query: str, **params) -> dict:
    """Async search using BeamXNG"""
    params['q'] = query
    params.setdefault('format', 'json')
    
    async with aiohttp.ClientSession() as session:
        async with session.get(
            "http://localhost:8080/search",
            params=params
        ) as response:
            return await response.json()

# Example usage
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
        params={"q": query, "format": "json"}
    )
    results = response.json().get('results', [])
    return "\n".join([
        f"{r['title']}: {r['content'][:200]}..." 
        for r in results[:5]
    ])

search_tool = Tool(
    name="Web Search",
    description="Search the web for current information",
    func=searxng_search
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
      ...params
    }
  });
  return response.data;
}

// Example usage
search('artificial intelligence news', {
  categories: 'general,science',
  language: 'en'
}).then(results => {
  results.results.forEach(r => {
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
      params: req.query
    });
    res.json(response.data);
  } catch (error) {
    res.status(500).json({ error: 'Search failed' });
  }
});

app.listen(3000);
```

---

## Curl

### Basic Search
```bash
curl "http://localhost:8080/search?q=rust+programming&format=json"
```

### With Parameters
```bash
curl "http://localhost:8080/search?q=machine+learning&format=json&categories=science&engines=google,duckduckgo&language=en&time_range=month"
```

### Pretty Print
```bash
curl -s "http://localhost:8080/search?q=rust&format=json" | jq '.'
```

### Extract URLs Only
```bash
curl -s "http://localhost:8080/search?q=rust&format=json" | jq -r '.results[].url'
```

### Health Check
```bash
curl "http://localhost:8080/health" | jq '.'
```

### List Instances
```bash
curl "http://localhost:8080/instances" | jq '.'
```

---

## Advanced Usage

### Load Balancing Test
```bash
# Test different strategies
BEAMXNG_STRATEGY=roundrobin ./beamxng &
BEAMXNG_STRATEGY=latency ./beamxng -p 8081 &
BEAMXNG_STRATEGY=random ./beamxng -p 8082 &
```

### Custom Port
```bash
BEAMXNG_PORT=3000 ./beamxng
```

### Listen on All Interfaces
```bash
BEAMXNG_ADDR=0.0.0.0 ./beamxng
```

---

## Troubleshooting

### Check if BeamXNG is Running
```bash
curl http://localhost:8080/health
```

### View Available Instances
```bash
curl http://localhost:8080/instances | jq 'length'
```

### Test Search
```bash
curl -s "http://localhost:8080/search?q=test&format=json" | jq '.results | length'
```

### Check Logs
BeamXNG outputs logs to stdout. Run with debug logging:
```bash
RUST_LOG=debug ./beamxng
```
