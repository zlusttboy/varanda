# Mesinha: desenho do app

Data: 28/12/2026. Situação: aprovado, com servidor de mídia separado para chamadas maiores. O nome final é Mesinha (30/12/2026); "Varanda" foi o provisório e continua no endereço do servidor e no repositório.

## O que foi pedido

- Um aplicativo que funcione como o Discord, com todas as funções.
- Uso só entre o dono e os amigos. Não é produto público por enquanto.
- Chamadas maiores, com servidor de mídia separado, mesmo exigindo mais instalação. Trocado em 29/12/2026 por chamadas sem limite de minutos e com o menor atraso possível.
- Tudo em Rust, telas e servidor, para o app ser bem leve (28/12/2026).
- Só para PC com Windows. Não há versão de navegador nem de celular (28/12/2026).
- Sem pagar, sem cartão de crédito e sem banco de dados no computador do dono (28/12/2026).

O restante é proposta minha para atender a isso.

## Funções

### Contas e perfil
- Cadastro com usuário e senha. Só entra quem tem convite; a primeira conta criada é a administradora.
- Foto, nome de exibição, bio e status personalizado.
- Online, ausente, não perturbe e invisível.
- Senha esquecida: o administrador gera um link de troca (não depende de e-mail).

### Servidores e canais
- Criar vários servidores, com ícone e convites com validade e limite de usos.
- Categorias, canais de texto, de avisos e de voz, com ordem ajustável.
- Cargos com cor e permissões, e exceções por canal (canal privado, por exemplo).
- Expulsar, banir, silenciar por tempo e registro de ações da moderação.

### Mensagens
- Tempo real, histórico, editar, apagar, responder e "está digitando".
- Reações, emojis próprios do servidor, menções a pessoa, cargo e todos.
- Negrito, itálico, código, citação, spoiler e links.
- Tópicos, mensagens fixadas, enquetes e busca com filtros.
- Imagens, vídeos, áudios e arquivos de até 25 MB, com arrastar e colar.
- Marcação de não lidas por canal.

### Amigos e conversas diretas
- Pedido de amizade, bloqueio, conversa a dois e em grupo.

### Voz, vídeo e tela
- Canais de voz e chamadas nas conversas diretas.
- Câmera, compartilhar tela, mudo, ensurdecer e volume por pessoa.
- Indicador de quem está falando, apertar para falar e painel de sons.

### Avisos e integrações
- Notificações do Windows com o app aberto ou ao lado do relógio, com silenciar por canal e servidor.
- Webhooks e uma API simples para bots com token próprio. O uso está em [robos.md](robos.md).

## Fora do desenho

- Assinatura paga, impulsos e loja: não fazem sentido entre amigos.
- Descoberta pública de servidores: o app é fechado.
- Jogos e atividades dentro da chamada: cada um é um projeto próprio.
- Celular e navegador: o dono escolheu só o programa de Windows.

## O que seria um fracasso

- Fugir das duas referências escolhidas pelo dono em 30/12/2026: a estrutura do RustCord e a aparência do React Bits. Ver [estudo-visual.md](estudo-visual.md).
- Alguém ler canal privado ou conversa alheia. O servidor confere a permissão em toda leitura, envio, busca, download de arquivo e entrada em chamada.
- Perder o histórico.

## Caminhos considerados

1. **App próprio, chamadas diretas entre os participantes.** Um só programa para rodar e nenhum serviço pago. O limite é a internet de quem transmite: planejado para cerca de 8 pessoas em voz e 4 com câmera ou tela.
2. **App próprio com servidor de mídia separado, LiveKit (escolhido).** Aguenta chamadas maiores. Exige mais um programa rodando, portas abertas e uma máquina com boa internet.
3. **Adaptar um projeto aberto pronto.** Chega mais rápido a muitas funções, mas o visual e o código ficam presos ao projeto original.

O caminho 1 foi a minha recomendação inicial. O dono escolheu o 2 para ter chamadas maiores. Em 29/12/2026 ele pediu para falar sem limite de tempo e recusou usar o próprio PC como servidor. Como o LiveKit grátis para em 5.000 minutos por mês, a chamada passou a ser direta, e o LiveKit ficou só de reserva.

## Como será feito

Dois programas em Rust, no mesmo projeto:

- **App** (pasta `app`): programa de Windows com janela própria, feito com [Slint](https://slint.dev), sem navegador por dentro. O desenho é feito pelo processador, sem carregar a placa de vídeo. A licença gratuita do Slint pede que o app mostre que usa Slint.
- **Servidor** (pasta `servidor`): axum e libsql. Mantém as rotas, os textos de erro e o formato de banco da primeira versão.

Regras:

- Nada é compilado no computador do dono, que não tem espaço. O GitHub, em repositório privado, compila, testa e entrega o programa pronto.
- Hospedagem sem pagar e sem cartão:
  - Render grátis roda o servidor: 512 MB de memória e 5 GB de tráfego por mês. Dorme após 15 minutos sem uso, leva cerca de 1 minuto para acordar e perde o disco ao dormir, então nada é gravado nele.
  - Turso grátis guarda o banco e os arquivos enviados: 5 GB no total.
  - LiveKit Cloud grátis leva só as chamadas em que a ligação direta falha: 5.000 minutos por mês, somando cada pessoa. Ao acabar, essas chamadas param e nada é cobrado.
- Voz, câmera e tela vão direto de um computador ao outro, com a parte de WebRTC do kit do LiveKit. O servidor confere a permissão e leva os recados com que dois computadores se acham. Se ele cair, a chamada continua.
- Cada vídeo sai uma vez para cada pessoa, então fica menor com mais gente. O planejado é cerca de 8 pessoas em voz e 4 com câmera ou tela.
- Se dois computadores não se acham em 15 segundos, a chamada inteira muda para o LiveKit, com um passe curto do servidor. A chave do LiveKit nunca vai para o app.
- Na ligação direta, quem está na chamada consegue descobrir o endereço de internet dos outros.
- O som passa por um misturador próprio, porque o kit não tem volume por pessoa. O corte de eco é o do kit.
- A tela inteira passa o som só dos programas que a pessoa permite, e uma janela passa só o som dela. O Windows entrega o som de um programa junto com o dos que ele abriu; quem abriu um programa proibido fica de fora, para nada vazar. As vozes da chamada nunca voltam. Os sons do próprio Windows não passam.
- Os ajustes deste computador (aparelhos de voz, tecla de falar, volumes e o que acontece ao fechar a janela) ficam em `%APPDATA%\Varanda\ajustes.json`, um arquivo de poucas letras. Conversas e contas continuam só no servidor.
- Fechar a janela deixa a Mesinha ao lado do relógio. O servidor decide quem é avisado de cada mensagem, e o app só mostra o aviso quando não está na frente. Enquanto não há menções, dá para avisar de tudo ou silenciar, por canal e por servidor. Resposta em tópico não avisa.
- Robôs usam só as rotas deles, com os cargos que receberem. Um webhook só escreve texto no canal dele. O banco guarda o resumo da chave, nunca a chave.
- No ar, a primeira conta só é criada com o código `FIRST_INVITE`, para um estranho não virar administrador.
- Senhas com `scrypt`, com no máximo dois cálculos ao mesmo tempo, para caber na memória do Render. Limite de tentativas de login e validação de toda entrada.
- Arquivos que não são mídia são baixados, nunca abertos dentro do app.
- Cores, ladrilhos e textos vêm da primeira versão. O [React Bits](https://reactbits.dev/get-started/index) é só referência visual: nada dele é instalado nem copiado.

A primeira versão, em Node.js e React (pastas `server`, `web` e `test`), serve de referência enquanto cada parte é refeita. Ela sai do projeto quando o app em Rust fizer tudo o que ela faz.

## Acesso dos amigos

- Cada amigo recebe o programa de Windows e um código de convite.
- O programa não terá assinatura digital, que é paga. Na primeira vez, o Windows pode mostrar um aviso de "fornecedor desconhecido".
- Nada será publicado sem autorização do dono.

## Ordem de construção

Cada parte só termina depois de compilada e testada no GitHub.

1. Entrada: criar conta, entrar e sair, no servidor e na janela.
2. Servidores, canais, cargos e mensagens em tempo real.
3. Mensagens completas: arquivos, reações, respostas, tópicos, enquetes e busca.
4. Amigos, conversas diretas e grupos.
5. Voz, câmera e tela.
6. Moderação, avisos do Windows, webhooks e robôs.
7. Servidor no ar (Render, Turso e LiveKit Cloud) e revisão de segurança.

## Testes

- No servidor: permissões, login, convites, mensagens e acesso a arquivos.
- No app: as telas são desenhadas sem monitor, usadas pelo teclado e salvas como imagem para conferência.
- Chamadas, microfone e câmera precisam de um teste real com os amigos.

## A cargo de quem constrói

Paleta, tipografia, ícones, sons, estrutura das tabelas e organização do código.
