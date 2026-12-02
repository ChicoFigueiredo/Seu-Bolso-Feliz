# ADR-023 — O SBF no Chico Hub: ponte no PC e ações duráveis no Gateway

**Data:** 2026-12-01 · **Status:** aceita · **Spec:** [18](../specs/18-chico-hub.md) ·
**Relaciona:** [ADR-012](2026-11-12-adr-012-nucleo-rust.md),
[ADR-013](2026-11-12-adr-013-servidor-autoritativo.md),
[ADR-015](2026-11-12-adr-015-privacidade.md),
[ADR-019](2026-11-16-adr-019-planejamento-local.md)

## Contexto

O usuário quer ver o controle mensal, informar pagamentos, dar ordens à Rita e mandar
comprovantes pelo Chico Hub, no celular. O que há de fato:

- **O ADR-013 faz do servidor a autoridade** do livro-caixa, mas o `sbf-servidor` existe só
  como código, sem prova de deploy.
- **O ADR-019 abriu uma exceção:** o planejamento mora só no PC, em
  `<cofre>/planejamento.sqlite`, sem sincronização. As ocorrências são calculadas, não
  gravadas. Quem decide o controle mensal é o PC.
- **O Hub é o oposto do PC em disponibilidade.** O Gateway fica na VPS, ligado; o PC não. Uma
  ação do Hub expira em 120 s (`409 ACTION_EXPIRED`). Os envios (compartilhar) já são
  duráveis: ficam na Caixa de Entrada do Gateway, com lease e `ack`.
- **A proposta original** do usuário previa um worker na VPS, uma fila no Postgres e uma
  réplica do livro confirmado, com o PC buscando comandos na fila.

## Decisão

O CEO decidiu (grill de 2026-12-01):

- **A ponte mora no PC.** Um módulo Rust (`crates/sbf-hub`, chamado pelo `sbf worker`, no
  binário `sbf`, ADR-012) é o plugin `br.chico.seu-bolso-feliz`. Só abre conexões **de saída**
  (token `client_credentials`, long-poll). Publica Telas e ícone, consome ações e envios,
  publica alertas.
- **Nada do SBF na VPS.** Sem worker do SBF, sem fila no Postgres, sem réplica do livro. O
  Gateway guarda a última Tela publicada (com a hora da leitura) e o que o Hub já guarda de
  qualquer plugin.
- **Ações duráveis no Gateway.** É a única mudança de servidor. O plugin marca a ação como
  durável; o Gateway a mantém até o PC buscar, no máximo 7 dias; o Host mostra "Aguardando o
  computador". Cada ação tem id estável. É uma extensão **genérica** do Hub, para qualquer
  plugin, em PR e ADR do próprio repo do Hub.
- **Idempotência pelo id da ação.** O SBF grava o id na tabela `hub_acao`, no
  `planejamento.sqlite`, **na mesma transação** da alteração. Reenviar a ação ou tocar duas
  vezes dá um efeito só. Queda entre o commit e o `POST result` é reconhecida pelo id.
- **Proposta presa à revisão da ocorrência.** Se a ocorrência mudou, a ação não grava e a
  proposta vira "precisa revisar".
- **O PC continua sendo a autoridade do controle mensal.** O Hub só mostra e entrega pedidos.
- **Privacidade (ADR-015).** O Gateway é Destinatário Parcial: Telas, alertas e logs nunca
  levam CPF, conta, chave nem ID do Pix. O comprovante sobe só de ida e é apagado quando o
  SBF confirma o recebimento.
- **Extensões do Hub** (formulário, toque em item de lista, ações duráveis, compartilhar
  imagem e PDF, OCR e EXIF, versão real do app) são especificadas nos ADRs do Hub; a spec 18
  fixa o que o SBF exige delas.

## Alternativas rejeitadas

- **Worker do SBF na VPS, com fila no Postgres e réplica do livro** (a proposta original). A
  ação do Hub seria respondida na hora, mesmo com o PC desligado. Mas levaria à VPS um
  recorte do livro-caixa e dos documentos, abriria o caminho de volta para o PC (fila que o
  PC precisa buscar, com réplica que pode divergir) e criaria uma segunda autoridade, em
  conflito com o ADR-019. O servidor Rust do ADR-013 nem tem deploy. Custo alto para um
  ganho que uma extensão pequena do Gateway, as ações duráveis, também dá.
- **PC sem fila, com a ação expirando em 120 s.** Simples, e nada fica guardado fora do PC.
  Mas quem informa um pagamento com o PC desligado perderia a ação em silêncio, e o Hub
  mostraria erro justamente quando o usuário está fora de casa. Sem durabilidade a ponte não
  serve para o uso principal.

## Consequências

**Boas**

- Nenhum dado financeiro na VPS além da Tela Parcial (nomes, valores e datas) e, por até 7
  dias, o texto da ordem e os params de uma ação em espera. Sem réplica para vazar ou divergir.
- Uma só autoridade, o `planejamento.sqlite` no PC, como no ADR-019. A ponte reaproveita as
  operações e o Rastro que o MCP já tem.
- Reenviar, tocar duas vezes e perder a conexão no meio dão um efeito só.
- A durabilidade nasce no Gateway e serve a qualquer plugin do Hub.

**Ruins**

- **PC desligado = ordens esperam.** O usuário só vê o resultado quando o PC volta, com até 7
  dias de prazo. Passado o prazo, a ação expira sem ser aplicada.
- **Depende de uma extensão do Gateway e do Host** (ações duráveis, formulário, toque na
  lista, `HUB_VERSION` real). A F1 no celular só roda depois que o Host novo estiver
  instalado, e o merge no repo do Hub é do CEO.
- **O Gateway não tem Postgres.** Persiste em arquivo JSON, e reiniciar invalida os tokens
  M2M. A ponte renova o token e mostra "Desconectado" se a credencial deixou de valer; a
  perda do arquivo do Gateway perde as ações em espera.
- **Registro do plugin manual.** Só o CEO tem as credenciais de admin e roda
  `scripts/hub/ligar-hub-sbf.sh`.
- **A Rita do Hub** usa a Anthropic, com reserva no OpenRouter, em nível Parcial. Revisa só
  para ordens a D13 da spec 15; a Rita da janela segue em nível Completo.
- **O modelo de pago informado muda** de valor único para soma de pagamentos informados, com
  migração e backup, no mesmo PR da F1.
