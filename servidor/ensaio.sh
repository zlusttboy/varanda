#!/usr/bin/env bash
# Ensaio da subida: monta a imagem, liga em um banco remoto e confere que nada se perde quando o servidor dorme.
set -euo pipefail
certo() { echo "certo: $1"; }
erro() { echo "ERRO: $1"; docker logs varanda 2>&1 | tail -20 || true; exit 1; }
base=http://127.0.0.1:4310
# O GitHub põe aqui a versão de verdade; no ensaio, basta uma de mentira.
mkdir -p programa
echo '{"build":1}' > programa/versao.json
head -c 1000 /dev/urandom > programa/mesinha.exe.gz
docker build -q -t varanda . > /dev/null
echo "imagem: $(docker image inspect varanda --format '{{.Size}}') bytes"
docker network create ensaio > /dev/null
docker run -d --name banco --network ensaio ghcr.io/tursodatabase/libsql-server:v0.24.32 > /dev/null

if docker run --rm --network ensaio -e TURSO_URL=http://banco:8080 -e TURSO_TOKEN=x varanda 2> /dev/null; then erro "subiu sem o código da primeira conta"; fi
certo "recusa subir sem FIRST_INVITE"

docker run -d --name varanda --network ensaio -p 4310:10000 -e PORT=10000 -e ORIGIN="$base" --memory 512m --cpus 0.5 \
  -e TURSO_URL=http://banco:8080 -e TURSO_TOKEN=x -e FIRST_INVITE=codigo-do-dono varanda > /dev/null
espera() { for _ in $(seq 60); do curl -sf "$base/api/health" > /dev/null && return; sleep 0.5; done; erro "não respondeu"; }
espera; certo "no ar com o banco remoto"

pede() { curl -s -b pote -c pote -X "$1" "$base$2" -H 'content-type: application/json' "${@:3}"; }
conta() { pede POST /api/register -d "{\"username\":\"$1\",\"password\":\"senha longa\",\"invite\":\"$2\"}" -o /dev/null -w '%{http_code}'; }
[ "$(conta intruso chute)" = 403 ] || erro "um estranho criou a primeira conta"
[ "$(conta dona codigo-do-dono)" = 201 ] || erro "a dona não criou a conta"
certo "só o código certo cria a primeira conta"
pede POST /api/spaces -d '{"name":"Quintal"}' | jq -e .space.id > /dev/null || erro "servidor não criado"
[ "$(curl -s -o /dev/null -w '%{http_code}' "$base/api/program/file")" = 401 ] || erro "um estranho baixou o programa"
curl -s -b pote "$base/api/program/file" | cmp - programa/mesinha.exe.gz || erro "o programa voltou diferente"
certo "só quem tem conta baixa a versão nova"
head -c 3000000 /dev/urandom > foto.bin
arquivo=$(curl -s -b pote -X POST "$base/api/channels/1/files?name=foto.bin" --data-binary @foto.bin | jq -r .file.id)
pede POST /api/channels/1/messages -d "{\"body\":\"Tem pão de queijo\",\"files\":[\"$arquivo\"]}" | jq -e .message.id > /dev/null || erro "mensagem não enviada"
pede POST /api/spaces/1/roles -d '{"name":"Moderação","perms":64}' | jq -e .role.id > /dev/null || erro "cargo não criado"

printf '\x89PNG\r\n\x1a\nfoto' > retrato.png
retrato=$(curl -s -b pote -X PUT "$base/api/me/avatar" --data-binary @retrato.png | jq -r .avatar)

docker restart -t 2 varanda > /dev/null; espera
[ "$(pede GET /api/channels/1/messages | jq -r '.messages[0].body')" = "Tem pão de queijo" ] || erro "a mensagem sumiu"
[ "$(pede GET '/api/spaces/1/search?q=pao' | jq '.messages | length')" = 1 ] || erro "a busca não achou"
curl -s -b pote "$base/api/files/$arquivo" | cmp - foto.bin || erro "o arquivo voltou diferente"
curl -s -b pote "$base/api/images/$retrato" | cmp - retrato.png || erro "a foto de perfil voltou diferente"
certo "conta, foto, mensagem, busca e arquivo continuam depois de reiniciar"
# Parado, ele não pode ficar falando com o banco: o tráfego do Render grátis é de 5 GB por mês.
saiu() { docker run --rm --network container:varanda busybox awk '/eth0/ { print $10 }' /proc/net/dev; }
saiu > /dev/null; sleep 5; antes=$(saiu); sleep 45; depois=$(saiu)
echo "parado por 45 s: $((depois - antes)) bytes"
[ $((depois - antes)) -lt 3000 ] || erro "parado, o servidor continua falando com o banco"
antes=$(saiu); for _ in $(seq 20); do pede GET /api/channels/1/messages > /dev/null; done; depois=$(saiu)
echo "abrir a conversa: $(((depois - antes) / 20)) bytes por vez, contando a resposta"
certo "parado, não gasta tráfego"
pede DELETE /api/spaces/1 > /dev/null
[ "$(curl -s -b pote -o /dev/null -w '%{http_code}' "$base/api/files/$arquivo")" = 404 ] || erro "apagar o servidor deixou o arquivo"
certo "apagar o servidor leva junto o que era dele"
docker stats --no-stream --format 'memória: {{.MemUsage}}' varanda
