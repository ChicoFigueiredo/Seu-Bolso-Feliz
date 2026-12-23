# ADR-024 — O compromisso procura o próprio pagamento, e o app encolhe para três lugares

**Data:** 2026-12-23 · **Status:** aceita · **Spec:** [19](../specs/19-vigias-e-redesenho.md) ·
**Relaciona:** [ADR-012](2026-11-12-adr-012-nucleo-rust.md),
[ADR-014](2026-11-12-adr-014-inventario-no-desktop.md),
[ADR-019](2026-11-16-adr-019-planejamento-local.md),
[ADR-021](2026-11-17-adr-021-regras-de-reconhecimento.md),
[ADR-023](2026-12-01-adr-023-sbf-no-chico-hub.md)

## Contexto

Até aqui o caminho partia do documento: ele chegava, um padrão o reconhecia, a triagem pedia a
opinião do usuário e uma ação do padrão o ligava à ocorrência. A conciliação com o banco só
rodava quando alguém pedia. O resultado:

- o usuário tria documento por documento para descobrir o que já estava pago;
- três lugares decidem a mesma ligação (padrão, conciliação sob demanda e assinatura), com
  critérios diferentes;
- as fontes param em silêncio, e a tela mostra "em aberto" onde o certo é "não sei";
- o menu tem mais de 30 itens, e nenhum responde "o que falta pagar e o dinheiro dá?".

## Decisão

O usuário decidiu (grill de 2026-12-21 a 2026-12-23, com protótipo aprovado):

- **O sentido se inverte.** Cada compromisso tem **vigias**, e são eles que procuram a prova. O
  padrão de reconhecimento só extrai campos do documento; não liga mais nada a ocorrência.
- **Dois tipos.** O vigia do banco concilia. O vigia de documento confere, ou dá o pago
  informado enquanto o banco não chega. Prova do banco vence.
- **O vigia ativo age sozinho só com candidato único dentro da faixa**, sempre com Desfazer.
  Empate, valor fora da faixa e vigia em rascunho viram pergunta. O que o usuário desfez não é
  refeito.
- **Os vigias rodam no worker**, depois de cada coleta e de hora em hora.
- **Fonte parada é dita.** A luz fica cega, com o tempo sem coleta. Nunca se conclui "não
  pagou" de uma fonte sem coleta recente.
- **Três lugares e uma Oficina.** Ciclo, Sem dono e Dinheiro; vigias, padrões, conexões e
  coletas ficam na Oficina. Uma barra única (Ctrl+K) procura e manda na Rita. Um painel
  lateral só, a Prova. As exceções passam pelo Decidir, uma pergunta por vez.
- **O passado é cortado** no início do acompanhamento: sai dos totais e dos vigias, e nada é
  apagado.
- **A tela velha sai no mesmo PR** em que a nova cobre o que ela fazia.

## Alternativas recusadas

- **Melhorar os padrões e manter a ligação neles.** Cada fornecedor exigiria um padrão, e o
  débito sem documento continuaria sem dono.
- **Conciliar tudo por semelhança, sem vigia.** Já existia (valor e data próximos) e erra
  justamente nos valores redondos e repetidos, que são os mais comuns.
- **Um estágio de confiança entre ativo e consolidado.** O Desfazer cobre o risco com menos
  estados para entender.
- **Manter as telas antigas ao lado das novas.** Foi como o menu chegou a 30 itens.

## Consequências

- O motor de vigias é uma função pura no `sbf-planejamento`: recebe ocorrências, vigias e
  candidatos, e devolve ligações e perguntas. Janela, worker, MCP e Hub usam a mesma.
- `Assinatura` e as ações de ligar dos padrões deixam de existir quando os vigias as cobrem.
- O valor da tela depende da coleta. Por isso a primeira fatia é fazer as fontes coletarem
  sozinhas.
- Quem procurava uma tela apagada a encontra pela barra única.
