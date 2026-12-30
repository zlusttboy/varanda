# Mesinha: estudo visual

Data: 30/12/2026. Duas referências, escolhidas pelo dono:

- **RustCord** (https://github.com/VRonGitHub/RustCord): a estrutura das telas e o overlay.
- **React Bits** (https://reactbits.dev): fundos, entrada, componentes e transições. As 240 peças foram vistas nas prévias do site.

Este estudo troca a regra antiga de "layout original" do [desenho](desenho-varanda.md): agora a ordem é ficar o mais parecido possível com as duas.

## Regras

- Nada do React Bits é baixado nem copiado. Cada peça é refeita do zero em Rust, a partir do que se vê.
- O RustCord usa a licença PolyForm Noncommercial 1.0.0. O uso entre amigos cabe nela. O "Sobre" leva o aviso `Copyright (c) 2026 VRonGitHub (https://github.com/VRonGitHub/RustCord)`.
- Marcas do Discord (logotipo, Nitro, impulsos, loja, missões) ficam de fora.

## Estrutura (RustCord)

Medidas em pixels.

| Parte | Medida |
|---|---|
| Barra de título | 32 de altura; voltar e avançar à esquerda, nome no centro, janela à direita |
| Fileira de servidores | 72 de largura; ícone 40, linha 48 |
| Marca branca do servidor | altura 40 escolhido, 20 com o mouse, 8 com novidade |
| Servidores + canais | 375; ajustável de 264 a 432 |
| Capa do servidor | no topo dos canais, com o nome por cima |
| Linha de canal | 34, com fundo de 32 e canto 8; ícone 20; nome a 36 da borda |
| Painel da voz e do usuário | flutua embaixo, sobre servidores e canais; linha do usuário 58, foto 32 |
| Cabeçalho | 48 |
| Membros | 264, separados por cargo |
| Perfil na conversa direta | 320 |
| Quadro da chamada | de 200 a 880 de largura; vão 8, canto 8 |
| Barra da chamada | grupos de 50 com canto 12; botões 40; desligar 66 |
| Conversa ao lado da chamada | mínimo 300 |

Na chamada, os controles somem quando o mouse descansa e voltam quando ele mexe.

### Cores do tema escuro

Fundo `#121214`, colunas `#1a1a1e`, conversa `#202024`, cartões `#242429` e `#28282d`. Texto `#efeff1`, forte `#fbfbfb`, fraco `#96979e`, canais `#81828a`. Fala `#23a55a`, perigo `#d22d39`.

### Overlay

- **Durante o jogo:** só o que foi fixado aparece, e os cliques passam direto. Quem fala fica a 90%, quem está calado a 40%. Aviso dura 5 segundos.
- **Destravado:** o jogo escurece (preto a 72%). No canto superior direito ficam "Quadros", "Esconder tudo", "Voltar ao lugar" e fechar, com o atalho embaixo.
- **Quadros:** voz, ações rápidas, avisos (320 de largura) e conversa (400 de largura). Cada um se arrasta, gruda na borda mais próxima, e pode ser fixado ou escondido.
- A janela só existe enquanto há jogo na frente. Nada é injetado no jogo.

## Aparência e movimento (React Bits)

Preto quase puro, cartões cinza-escuros de canto 16 a 24 com moldura fina, botão principal branco com texto preto, e roxo como única cor de destaque.

| Peça | Onde entra |
|---|---|
| Silk, Grainient, Aurora, Balatro, Dither, Threads | fundo da entrada; a mesma arte vira capa de servidor e de perfil |
| Blur Text | marca Mesinha na entrada |
| Stepper | criar conta: convite, nome, senha |
| Border Glow | moldura do cartão de entrada |
| Rubber Segment | Entrar / Criar conta, e abas |
| Dock | fileira de servidores cresce perto do mouse |
| Glide Select | destaque que desliza entre canais, e menus |
| Animated List | mensagem que chega |
| Counter | número de uma reação |
| Bell Toggle | silenciar o canal |
| Swipe Toast | aviso com pavio que queima |
| Voice Pill | microfone na chamada abre as barras da voz |
| Electric Border | moldura de quem fala na chamada |
| Profile Card | perfil na conversa direta, inclina com o mouse |
| Squish Switch | chaves dos ajustes e dos programas ouvidos na tela |
| Call Chip | atualização: o preenchimento avança e termina em "Reiniciar" |

### Tempos

- Botão apertado: 97% em 0,12 s.
- Menu e aviso: 0,2 s. Janela: cresce de 95% em 0,24 s e sai em 0,14 s.
- Mensagem nova: 0,2 s. Trocar de canal: a seleção desliza em 0,2 s e o texto troca na hora.
- Com movimento reduzido no Windows, ou janela sem foco, os fundos param e o resto só muda de opacidade.

## Peso

O app desenha pelo processador. Por isso cada fundo é calculado numa imagem pequena e ampliado, no máximo 30 vezes por segundo, e só enquanto aparece. O protótipo usa essa mesma conta, sem placa de vídeo, para não prometer o que o app não entrega.

Tempo de cálculo por quadro no protótipo, numa janela de 1440 × 900, em um núcleo do PC do dono: Aurora 0,2 ms, Brasa 1,3, Retícula 1,8, Fios 4,8, Seda 5,7, Tinta 8,1. A 30 quadros por segundo há 33 ms para cada um. Falta medir no app a ampliação e o desenho da janela, que entram por cima disso.

O protótipo está em [prototipos/mesinha.html](prototipos/mesinha.html).

Nome decidido em 30/12/2026: **Mesinha**. A marca está em [marca/guia.html](marca/guia.html); os arquivos saem de `python docs/marca/marca.py docs/marca`.
