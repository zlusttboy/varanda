# Webhooks e robôs

Quem administra um servidor cria os dois em Servidor, "Robôs e webhooks". A chave ou o endereço aparece uma vez só. Quem tiver um deles escreve no servidor, então guarde como uma senha. Se vazar, apague e crie outro.

Nos exemplos, troque `https://varanda.exemplo` pelo endereço do servidor de vocês.

## Webhook

Publica texto em um canal só, e mais nada. Serve para um placar, um lembrete ou o aviso de outro programa.

```powershell
Invoke-RestMethod -Method Post -Uri "https://varanda.exemplo/api/webhooks/CHAVE" -ContentType "application/json; charset=utf-8" -Body '{"body":"Casa 3, visita 2"}'
```

- `body` leva de 1 a 4000 caracteres. Outros campos são ignorados.
- São até 30 mensagens por minuto. Passou disso, a resposta é 429.

## Robô

É um membro do servidor. Vê só os canais que os cargos dele deixam, e só modera se tiver um cargo para isso. Manda a chave em todo pedido, no cabeçalho `Authorization: Bot CHAVE`.

| Pedido | O que faz |
|---|---|
| `GET /api/me` | Mostra quem é o robô |
| `GET /api/spaces` e `GET /api/spaces/{servidor}` | Servidor, canais, cargos e pessoas |
| `GET /api/channels/{canal}/messages` | Últimas 50 mensagens. `?before=` e `?after=` com o número de uma mensagem mudam a página |
| `POST /api/channels/{canal}/messages` | Escreve `{"body":"oi"}`. Aceita `replyTo`, `thread`, `files` e `poll` |
| `PATCH` e `DELETE /api/messages/{mensagem}` | Edita e apaga |
| `PUT` e `DELETE /api/messages/{mensagem}/reactions` | Reage com `{"emoji":"👍"}` |
| `POST /api/channels/{canal}/files?name=foto.png` | Envia o arquivo que vier no corpo do pedido. O `id` da resposta vai na lista `files` da mensagem |
| `GET /api/spaces/{servidor}/search?q=palavra` | Busca |
| `DELETE /api/spaces/{servidor}/members/{pessoa}` | Expulsa |
| `PUT /api/spaces/{servidor}/bans/{pessoa}` | Bane, com `{"reason":"motivo"}` |
| `PUT /api/spaces/{servidor}/mutes/{pessoa}` | Silencia por `{"minutes":10}`. Zero encerra |

Conta, amigos, conversas diretas, convites, chamadas e ajustes do servidor respondem 403.

Para saber das mensagens na hora, o robô abre um WebSocket em `/ws` com o mesmo cabeçalho. Cada evento é um objeto JSON com `type`, como `message.created`, que traz a mensagem em `message`. O robô também recebe as próprias mensagens: ignore as que têm `author_id` igual ao dele, para ele não responder a si mesmo.
