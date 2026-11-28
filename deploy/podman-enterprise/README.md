# 3-Zone · 5-Pod Podman 엔터프라이즈 레퍼런스 스택

`dok3search`를 중심으로 Ingress(`nginx`), MCP Gateway(`llmgw`), SCM(`forgejo`), DB(`postgres`)를 3개 네트워크 존으로 분리해 기동하는 Podman 레퍼런스 구성입니다.

## 토폴로지 및 망분리

| Zone | Pod | 네트워크 | 역할 | 호스트 포트 |
| --- | --- | --- | --- | --- |
| **Ingress** | `pod-nginx` | `net-ingress` | 리버스 프록시 (`/`, `/git/`, `/mcp`) | `18080:8080` |
| **Gateway** | `pod-mcpgw` | `net-ingress`, `net-app` | `LeeYudok/llmgw` MCP 게이트웨이 | 없음 |
| **App** | `pod-search` | `net-ingress`, `net-app`, `net-data` | `dok3search` (`:8081`, `/mcp` Bearer 인증) | 없음 |
| **App** | `pod-scm` | `net-ingress`, `net-app`, `net-data` | Forgejo (`:3000`) | `2223:2222` |
| **Data** | `pod-pg` | `net-data`, `net-app` | PostgreSQL 17 (`:5432`) | 없음 |

- `pod-nginx`는 `net-ingress`에만 연결되어 있어 `pod-pg:5432`에 직접 접근할 수 없습니다.

## 빠른 시작

1. 환경변수 파일 생성 및 시크릿 설정:
   ```bash
   cd deploy/podman-enterprise
   cp .env.example .env
   # .env 에서 POSTGRES_PASSWORD, POC_CLIENT_KEY, SEARCH_MCP_KEY 수정
   ```
2. `llmgw` 바이너리(`linux/arm64` 또는 `linux/amd64`)를 `./bin/llmgw`에 배치(또는 `.env`의 `LLMGW_BIN` 경로 지정).
3. 스택 기동:
   ```bash
   chmod +x up.sh down.sh
   ./up.sh
   ```

## 검증

```bash
# 1) dok3search 웹 UI
curl -sS -o /dev/null -w "%{http_code}\n" http://localhost:18080/

# 2) MCP Gateway tools/list
curl -sS -X POST http://localhost:18080/mcp \
  -H "Authorization: Bearer <POC_CLIENT_KEY>" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'

# 3) 망분리 확인 (pod-nginx -> pod-pg:5432 차단)
podman exec nginx-app sh -c 'nc -z -w2 pod-pg 5432 && echo REACHABLE || echo ISOLATED'
```

## 종료

```bash
./down.sh          # Pod만 제거 (볼륨·네트워크 유지)
./down.sh --purge  # Pod + 네트워크 + 볼륨 모두 제거
```
