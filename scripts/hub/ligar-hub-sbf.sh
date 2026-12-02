#!/usr/bin/env bash
# Liga o Seu Bolso Feliz ao Chico Hub (spec 18, ADR-023). Rode no PC de casa, com o `sbf` instalado:
#
#   bash scripts/hub/ligar-hub-sbf.sh
#
# O que faz: lê na VPS (por SSH) o token de admin e a senha da Borda, entra no admin, publica o
# manifesto do plugin (crates/sbf-hub/manifesto.json), concede ao plugin as capacidades que o
# manifesto pede (hoje `share.receive`, o comprovante compartilhado pelo celular), fixa a gravidade
# máxima em "important", cria a credencial M2M (só se a que está no chaveiro não valer: uma
# credencial sem `shares.consume` é trocada por uma nova), guarda o client_id e o segredo no
# chaveiro do SBF (`sbf hub credencial --stdin`), liga `hub.ativo` no worker.json, reinicia o
# `sbf-worker.service` e mostra `sbf hub estado`.
#
# Cards por ciclo (2026-12-02): o manifesto pede Hub 0.14.0 e SDK 0.8.0 (`homeGroup`, `onDemand`); o
# Gateway só o aceita depois de atualizado. Os escopos não mudam (`screens.publish` cobre o DELETE
# de Tela de detalhe).
#
# Nenhum token, senha ou segredo é impresso nem vai a argv: o segredo anda por pipe até o chaveiro e
# some da memória do script. Pode rodar de novo sem duplicar plugin nem credencial. Modelo:
# ligar-hub-ia-monitor.sh. Para ver as Telas sem ligar nada: `sbf hub telas --inventario <cofre>`.
set +x
set -euo pipefail
umask 077

HUB_BASE="${HUB_BASE:-https://hub.chicofigueiredo.com.br}"
HUB_SSH="${HUB_SSH:-root@ssh.chico-figueiredo.com.br}"
UNIDADE="${UNIDADE:-sbf-worker.service}"
RAIZ="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MANIFESTO="${MANIFESTO:-$RAIZ/crates/sbf-hub/manifesto.json}"
# Escopos da credencial M2M do plugin. `shares.consume` (F3) recebe o comprovante que o celular
# compartilha e exige que o manifesto peça `share.receive` (o manifesto é publicado antes).
SCOPES='["screens.publish","actions.consume","alerts.publish","alerts.resolve","shares.consume"]'

passo() { printf '\n== %s\n' "$*"; }
morrer() { printf '\nERRO: %s\n' "$*" >&2; exit 1; }

for c in curl jq ssh; do command -v "$c" >/dev/null || morrer "falta o comando $c"; done
[[ -f $MANIFESTO ]] || morrer "não achei $MANIFESTO"
PLUGIN="$(jq -r '.id' "$MANIFESTO")"
[[ $PLUGIN == br.chico.seu-bolso-feliz ]] || morrer "o manifesto não é o do Seu Bolso Feliz ($PLUGIN)"

# O binário do SBF: SBF=/caminho/sbf, ou o do PATH, ou o do target compartilhado.
SBF="${SBF:-$(command -v sbf || true)}"
if [[ -z $SBF ]]; then
  for c in "$HOME/.cache/sbf-target/compartilhado/release/sbf" "$HOME/.cache/sbf-target/compartilhado/debug/sbf"; do
    [[ -x $c ]] && { SBF="$c"; break; }
  done
fi
[[ -n $SBF && -x $SBF ]] || morrer "não achei o binário sbf (defina SBF=/caminho/do/sbf)"
"$SBF" hub manifesto >/dev/null || morrer "este sbf não conhece 'sbf hub' (compile a branch da spec 18)"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

passo "Credenciais do painel de admin"
TOKEN="${HUB_ADMIN_TOKEN:-}"
SENHA="${HUB_BASIC_PASS:-}"
if [[ -z $TOKEN || -z $SENHA ]]; then
  while IFS= read -r linha; do
    case $linha in
      T=*) TOKEN="${TOKEN:-${linha#T=}}" ;;
      P=*) SENHA="${SENHA:-${linha#P=}}" ;;
    esac
  done < <(ssh -o ConnectTimeout=10 "$HUB_SSH" \
    'sed -n "s/^HUB_ADMIN_TOKEN=/T=/p" /opt/chico-hub/.env; sed -n "s/^1) .*, senha /P=/p" /opt/chico-hub/credenciais.txt 2>/dev/null; true' || true)
fi
[[ -n $SENHA ]] || { read -rsp "Senha da Borda (usuário chico): " SENHA; echo; }
[[ -n $TOKEN ]] || { read -rsp "Token de admin do Hub: " TOKEN; echo; }
unset HUB_ADMIN_TOKEN HUB_BASIC_PASS
echo "ok (não exibidas)"

# api MÉTODO CAMINHO [args do curl] -> preenche CODIGO e CORPO. Nunca imprime o corpo.
CSRF=""
CODIGO=""
CORPO=""
api() {
  local metodo=$1 caminho=$2 saida
  shift 2
  saida="$(curl -sS --max-time 20 \
    -K <(printf 'user = "chico:%s"\n' "$SENHA") \
    -b "$TMP/cookies" -c "$TMP/cookies" \
    -H @<(printf 'x-admin-csrf: %s\n' "$CSRF") \
    -X "$metodo" -w '\n%{http_code}' "$@" "$HUB_BASE$caminho")" || morrer "sem resposta de $HUB_BASE$caminho"
  CODIGO="${saida##*$'\n'}"
  CORPO="${saida%$'\n'*}"
}
exigir() { # exigir "descrição" código...
  local oque=$1 c
  shift
  for c in "$@"; do [[ $CODIGO == "$c" ]] && return 0; done
  morrer "$oque: HTTP $CODIGO $(printf '%s' "$CORPO" | jq -r '.error.message? // .message? // empty' 2>/dev/null || true)"
}
campo() { printf '%s' "$CORPO" | jq -r "$@"; }

passo "Login no admin"
api POST /admin/api/login -H 'content-type: application/json' \
  --data-binary @<(TOKEN_ENV="$TOKEN" jq -nc '{token: env.TOKEN_ENV}')
exigir "login (confira a senha da Borda e o token)" 200
CSRF="$(campo .csrf)"
unset TOKEN
echo "ok"

passo "Publicar o manifesto"
api POST /admin/api/plugins -H 'content-type: application/json' --data-binary "@$MANIFESTO"
exigir "manifesto" 200 201
echo "ok: $PLUGIN $(campo .plugin.manifest.version) ($([[ $CODIGO == 201 ]] && echo criado || echo atualizado))"

passo "Conceder as capacidades do manifesto (share.receive)"
# Só o que o manifesto pede, e tudo concedido: o Gateway recusa capacidade que o manifesto não pediu.
api PUT "/admin/api/plugins/$PLUGIN/grants" -H 'content-type: application/json' \
  --data-binary "$(jq -c '{grants: ((.requestedCapabilities // []) | map({(.): "granted"}) | add // {})}' "$MANIFESTO")"
exigir "grants" 200
echo "ok: $(jq -r '(.requestedCapabilities // []) | join(" ")' "$MANIFESTO")"

passo "Gravidade máxima: important"
api POST "/admin/api/plugins/$PLUGIN/max-severity" -H 'content-type: application/json' --data-binary '{"maxSeverity":"important"}'
exigir "gravidade" 200
echo "ok"

passo "Credencial M2M"
api GET /admin/api/clients
exigir "listar credenciais" 200
# O client_id do chaveiro não é segredo; o segredo só se confere pelo `estado` (sem mostrá-lo).
ATUAL="$("$SBF" hub credencial --id 2>/dev/null || true)"
ESTADO="$("$SBF" hub estado 2>/dev/null || true)"
TEM_NO_CHAVEIRO=nao
[[ $ESTADO == *$'\ncredencial no chaveiro: sim'* ]] && TEM_NO_CHAVEIRO=sim
VALE="$(campo --arg id "$ATUAL" --arg p "$PLUGIN" --argjson s "$SCOPES" \
  '[.items[] | select(.clientId==$id and .pluginId==$p and (.disabled|not) and (($s - .scopes)|length)==0)] | length')"
OUTRAS="$(campo --arg id "$ATUAL" --arg p "$PLUGIN" \
  '[.items[] | select(.pluginId==$p and (.disabled|not) and .clientId!=$id) | .clientId] | join(" ")')"
if [[ -n $ATUAL && $VALE == 1 && $TEM_NO_CHAVEIRO == sim ]]; then
  echo "ok: a credencial do chaveiro continua válida; nada criado"
else
  api POST /admin/api/clients -H 'content-type: application/json' \
    --data-binary "$(jq -nc --arg p "$PLUGIN" --argjson s "$SCOPES" '{pluginId:$p, scopes:$s}')"
  exigir "criar credencial" 200 201
  [[ "$(campo '.clientId // empty')" == cli_* && -n "$(campo '.clientSecret // empty')" ]] \
    || morrer "a resposta não trouxe a credencial"
  NOVO_ID="$(campo .clientId)"
  # O segredo anda por pipe até o chaveiro: nunca em argv, arquivo nem tela.
  { campo .clientId; campo .clientSecret; } | "$SBF" hub credencial --stdin >/dev/null \
    || morrer "o chaveiro não guardou a credencial (o segredo já foi emitido: revogue $NOVO_ID no admin e rode de novo)"
  CORPO=""
  [[ $VALE == 1 ]] && OUTRAS="$ATUAL $OUTRAS"
  echo "ok: criada $NOVO_ID e guardada no chaveiro"
fi
[[ -z ${OUTRAS// /} ]] || echo "aviso: há outras credenciais ativas deste plugin (não revoguei): $OUTRAS"
api POST /admin/api/logout
unset SENHA

passo "Ligar a ponte no worker.json"
"$SBF" hub ativar

passo "Reiniciar $UNIDADE"
if systemctl --user cat "$UNIDADE" >/dev/null 2>&1; then
  systemctl --user restart "$UNIDADE"
  sleep 5
else
  echo "aviso: a unit $UNIDADE não está instalada (sbf worker instalar --inventario <cofre>); ligue o worker à mão"
fi

passo "Estado da ponte"
"$SBF" hub estado

passo "Pronto: o Seu Bolso Feliz está ligado ao Chico Hub."
