# Mesinha

App de conversa para um grupo de amigos. São dois programas em Rust: o app de Windows (`app`) e o servidor (`servidor`).

O que cada parte faz e a ordem de construção estão em [docs/desenho-varanda.md](docs/desenho-varanda.md).

## Compilar

O GitHub compila e testa a cada envio, na aba Actions. No fim de cada compilação ficam para baixar:

- `mesinha-windows`: o programa pronto.
- `telas`: imagens das telas.

As imagens também vão para o ramo `telas`, o que a compilação disse, para o ramo `saida`, e o programa pronto, para o ramo `programa`. Os três guardam só a última execução.

Quando tudo passa, o ramo `no-ar` recebe o servidor com a última versão do app dentro. O Render publica esse ramo, e o app de cada um oferece a atualização. O arquivo vem do ramo `programa`, aqui no GitHub, para não gastar o tráfego do Render; se não der, vem do próprio servidor. O número da versão é o da execução no GitHub e aparece em "Sobre a Mesinha".

No texto do commit, `[servidor]` compila só o servidor e `[checar]` só procura erros, sem testar.

O programa usa o servidor do endereço em `VARANDA_URL`, uma variável do repositório (Settings, Secrets and variables, Actions, Variables). Sem ela, o GitHub usa `https://varanda.onrender.com`.

## Servidor

Configurado por variáveis de ambiente:

| Variável | Para que serve |
|---|---|
| `TURSO_URL` e `TURSO_TOKEN` | Banco. Sem as duas, tudo fica na memória e some ao fechar. |
| `FIRST_INVITE` | Código que a primeira conta precisa informar. Obrigatório com o Turso. |
| `ORIGIN` | Endereço público, com `https://`. No Render, vem sozinho. |
| `LIVEKIT_URL`, `LIVEKIT_API_KEY` e `LIVEKIT_API_SECRET` | Reserva das chamadas, com os dados do projeto no LiveKit. Sem as três, a chamada direta funciona, e só quem não consegue essa ligação fica sem se ouvir. |
| `HOST` e `PORT` | Onde escuta. O padrão é `127.0.0.1` e `4310`. |

A primeira conta criada administra a Mesinha. As outras precisam de um código de convite.

## Pôr no ar

O [render.yaml](render.yaml) descreve o servidor para o Render, no plano grátis. As chaves são digitadas no painel do Render e nunca entram no repositório. Depois disso, cada envio que muda o servidor e passa nos testes sobe sozinho.

A cada envio, `servidor/ensaio.sh` monta a mesma imagem com um banco igual ao do Turso e confere que nada se perde ao reiniciar. O trabalho `falhas` procura problemas de segurança já conhecidos nas bibliotecas.

Outros programas podem escrever e ler nos canais: veja [docs/robos.md](docs/robos.md).

## Primeira versão

As pastas `server`, `web` e `test` são a versão anterior, em Node.js e React. Ficam como referência até o app em Rust fazer tudo o que ela faz.
