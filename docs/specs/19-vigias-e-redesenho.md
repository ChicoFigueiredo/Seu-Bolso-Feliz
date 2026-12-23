# Spec 19 — Vigias e redesenho em três lugares

**Data:** 2026-12-23 · **ADR:** [024](../arquitetura/2026-12-23-adr-024-vigias-e-tres-lugares.md) ·
**Protótipo aprovado:** [`prototipos/19-vigias.html`](prototipos/19-vigias.html) (dados fictícios) ·
**Termos:** Vigia, Janela do vigia, Luz, Linha do ciclo, Para resolver, Decidir, Sem dono, Oficina
e Início do acompanhamento, em [`CONTEXT.md`](../../CONTEXT.md).

## 1. Fatias

Cada fatia é um PR que se usa sozinho. A tela ou regra antiga sai no PR em que a nova a cobre.

| Fatia | O que entrega                                                                          |
| ----- | -------------------------------------------------------------------------------------- |
| F1    | As fontes coletam sozinhas: Pluggy no worker, prazo no Telegram, recuo, estado visível |
| F2    | Motor de vigias, migração, rascunhos do histórico, pré-teste, worker e MCP             |
| F3    | Tela Ciclo: manchete, linha, planilha com duas luzes, painel Prova                     |
| F4    | Decidir e Sem dono                                                                     |
| F5    | Menu de três lugares e Oficina, barra única, remoção das telas cobertas                |
| F6    | As perguntas do Decidir no Chico Hub                                                   |

## 2. F1 — Fontes

- **Pluggy em Rust.** O coletor lê a API (somente leitura), guarda o bruto no cofre em
  `entrada/pluggy/bruto-<data>/` e grava `registro`, `sub_registro`, `ciclo` e `varredura` no
  `inventario.sqlite` com as mesmas chaves (`pluggy:txn_…`, `pluggy:bill_…`) e os mesmos valores do
  script Bun. O script e o que só ele usava são apagados no mesmo PR.
- **Itens.** Os ids das conexões ficam em `pluggy.json`, na pasta de dados. Na primeira vez são
  lidos do último `contas.jsonl` do cofre. O Neon deixa de ser necessário.
- **Credenciais.** Chaveiro primeiro (`pluggy/app/client_id`, `pluggy/app/client_secret`), depois
  o ambiente. Nunca em log, erro ou argumento.
- **Incremental.** Janela de 10 dias antes da última coleta boa (transações mudam de `PENDING` para
  `POSTED`); a primeira vai a 90 dias. `pluggy_minutos` no `worker.json`, padrão 180, 0 desliga.
- **Comando.** `sbf pluggy coletar [--desde AAAA-MM-DD] [--simular]` e `sbf pluggy estado`.
- **Prazo.** O passo do Telegram tem limite de tempo (padrão 10 min). Estourou: cancela, registra
  `causa=externo` e o laço segue. O que já foi guardado permanece. O MCP usa o mesmo limite.
- **Recuo.** Falha de autorização suspende a fonte e é registrada uma vez, não a cada minuto. Só
  volta a tentar quando a credencial muda. Outras falhas recuam 1, 2, 4… intervalos, teto de 6 h.
- **Estado das fontes.** `worker-estado.json` ganha `fontes`, um mapa de id para
  `{ ultima_boa, dado_ate, ultimo_erro, falhas_seguidas }`. Ids: `pluggy`, `pluggy:<nome da
conta>`, `gmail:<id>`, `telegram`, `celular`, `nuvem`. Para as contas da Pluggy, `dado_ate` é o
  `lastUpdatedAt` da conexão: a API pode responder bem com o banco parado há dias.

## 3. F2 — Motor

### 3.1 Tipos (`crates/sbf-planejamento/src/vigia.rs`)

```rust
pub enum EstadoDoVigia { Rascunho, Ativo }
/// Valores em módulo, inclusive nas pontas.
pub struct Faixa { pub de: Centavos, pub ate: Centavos }
/// A identidade procurada. Basta UM dos campos preenchidos casar; doc é só dígitos.
pub struct Quem { pub texto: Option<String>, pub nome: Option<String>, pub doc: Option<String> }
pub enum Procura {
    Banco { conta: Option<String>, quem: Quem },         // conta = conta do extrato
    Documento { tipo: Option<String>, quem: Quem },
}
pub struct Vigia { pub id: String, pub estado: EstadoDoVigia, pub procura: Procura, pub faixa: Option<Faixa> }
/// Vigentes para uma competência: a lista de maior `desde` <= competência.
pub struct VigiasDoCompromisso { pub recorrente: String, pub desde: Competencia, pub vigias: Vec<Vigia> }

pub struct DocumentoAchado {
    pub sha256: String, pub nome: String, pub tipo: String,
    pub favorecido: Option<String>, pub doc: Option<String>, pub valor: Option<Centavos>,
    pub data: Option<Data>, pub vencimento: Option<Data>, pub competencia: Option<Competencia>,
    pub comprova_pagamento: bool, pub canal_filtrado: bool,
}
pub enum LuzDaProva { SemVigia, Achou, Procurando, Cega { dias: Option<u32> } }
pub struct Luzes { pub banco: LuzDaProva, pub documento: LuzDaProva }

pub enum Acao {
    Conciliar { ocorrencia: IdOcorrencia, movimento: String, valor: Centavos, data: Data, vigia: String },
    Vincular { ocorrencia: IdOcorrencia, sha256: String, vigia: String, informar: Option<(Centavos, Data)> },
}
pub enum Motivo { Empate, ForaDaFaixa, Divergencia, SemDono, Rascunho }
pub enum Achado { Movimento(MovimentoDoExtrato), Documento(DocumentoAchado) }
/// `id` é estável: o mesmo caso gera o mesmo id em toda rodada, no PC e no Hub.
pub struct Pergunta { pub id: String, pub motivo: Motivo, pub ocorrencia: Option<IdOcorrencia>,
    pub vigia: Option<String>, pub achados: Vec<Achado>, pub pre_teste: Option<PreTeste> }
pub struct Rodada { pub acoes: Vec<Acao>, pub perguntas: Vec<Pergunta> }
pub struct PreTeste { pub meses: u32, pub achados: u32, pub empates: u32, pub faltaram: Vec<Competencia> }

/// Pura: sem banco, relógio ou rede.
pub fn avaliar(entrada: &EntradaDaRodada) -> Rodada;
pub fn pre_testar(vigia: &Vigia, historico: &[Paga], movimentos: &[MovimentoDoExtrato]) -> PreTeste;
pub fn rascunhos_do_historico(historico: &[Paga], movimentos: &[MovimentoDoExtrato]) -> Vec<Vigia>;
```

### 3.2 Regras

1. **Janela.** Do dia seguinte ao vencimento da ocorrência anterior até ela ser conciliada, nunca
   antes do início do acompanhamento. Ocorrência vencida antes do início não recebe nada.
2. **Identidade antes de valor.** Sem casar conta (quando há) e `Quem`, o achado não é candidato.
   Texto e nome comparam normalizados, por palavras inteiras. Documento mascarado compara só os
   dígitos visíveis. Um vigia sem `Quem` preenchido é inválido.
3. **Sinal.** Compromisso de saída só casa débito; de entrada, só crédito. Transferência interna,
   pagamento de fatura, investimento e estorno ficam fora, como hoje.
4. **Candidato único dentro da faixa** com vigia ativo: `Conciliar` ou `Vincular`. O valor do banco
   vale no mês; o previsto dos meses seguintes não muda.
5. **Mais de uma ocorrência aberta:** a mais antiga, salvo competência dita pelo documento.
6. **Vários débitos:** somam na ordem de data até a faixa do previsto; a sobra vai para a próxima
   aberta do mesmo compromisso. Um movimento nunca é usado além do seu valor.
7. **Dois movimentos indistinguíveis para uma ocorrência**, ou um movimento que dois compromissos
   reivindicam: `Empate`. Não se escolhe por ordem.
8. **Fora da faixa:** `ForaDaFaixa`. **Banco e pago informado discordam no valor:** concilia pelo
   banco e abre `Divergencia`.
9. **Vigia em rascunho** nunca age. Gera uma pergunta só, com o pré-teste, e só se o compromisso
   tem ocorrência no ciclo atual.
   A faixa do rascunho tem folga de 10% (R$ 5 no mínimo, embaixo só até metade do menor valor).
   No pré-teste, um mês cujos candidatos são todos do próprio compromisso é acerto (regra 6), não
   empate.
10. **O que foi desfeito não volta.** O par ocorrência e movimento (ou documento) desfeito ou
    recusado fica gravado e é ignorado.
11. **Sem dono:** documento financeiro que nenhum vigia reivindicou, ou sem padrão vindo de canal
    filtrado, chegado depois do início do acompanhamento.
12. **Comprovante sem o débito ainda:** vincula e informa o pagamento. Boleto ou fatura só vincula.
13. **Comprovante de um débito já conhecido não é Sem dono.** Se o valor é igual, a data difere em até
    um dia e há um só movimento assim, o documento é a prova daquele movimento. Se o movimento já
    está conciliado, vincula à ocorrência dele; se não, acompanha o movimento quando ele achar dono.
14. **IOF de compra internacional é o mesmo pagamento.** A linha do IOF (de 3,0% a 4,5% da compra,
    mesma conta) tem a descrição da compra no mesmo dia, ou diz "IOF de compra internacional" até 4
    dias depois, e fica com a compra mais próxima cuja razão fecha. Só se casa o par sem outra leitura.
    A faixa compara a soma; o IOF não é
    candidato, empate nem Sem dono; acompanha a compra na conciliação (mesmo chegando depois) e sai
    com ela quando desfeita.

### 3.3 Gravação

- Migração 14: `vigias` (lista por compromisso e `desde`, em JSON), `vigia_recusas` (o que o usuário
  recusou) e índices. Exclusão lógica e gatilho sem DELETE, como as outras tabelas.
- `Alteracao::DefinirVigias` tem inversa. O autor das ações é `Autor::Regra { regra: "vigia:<id>" }`.
- Se a conciliação foi desfeita, o `Desfazer` restaura também o pago informado que ela trouxe.
- `Planejamento` ganha: `vigias(recorrente)`, `rodar_vigias(hoje)`, `perguntas(hoje)`,
  `responder(pergunta, resposta, hoje)`, `luzes(periodo, hoje)`, `propor_vigias(hoje)`.
- CPF e CNPJ de vigia nunca aparecem em log, resumo do histórico nem Tela do Hub.

### 3.4 Quem chama

Worker, depois de coleta com novidade e de hora em hora; MCP (`vigias_rodar`, `vigias_perguntas`,
`vigias_responder`, `vigias_definir`); janela, no "Coletar agora". `Assinatura` vira vigia do banco
na migração. As ações `VincularOcorrencia`, `ConciliarOcorrencia` e `ProvarRegistro` dos padrões
deixam de ser aplicadas: o motor recebe os campos e decide.

### 3.5 Corte do passado

O que venceu antes do início do acompanhamento sai de atraso, de "falta pagar" e do livre após
compromissos. Continua consultável no ciclo dele.

## 4. F3 — Tela Ciclo (rota `controle`, tela inicial)

- **Manchete.** "O dinheiro acaba em 10 de janeiro, 5 dias antes do salário." ou "O dinheiro chega
  até o fim do ciclo." Sem saldo conhecido: "Falta o saldo da conta para prever o ciclo."
- **Linha do ciclo.** Degraus do saldo dia a dia, área negativa em ouro, hoje marcado, um ponto por
  ocorrência (cheio = provado, vazado = aberto, tracejado = cega). Clicar no ponto seleciona a linha.
  Vencido e não pago entra em hoje. Saldo com mais de um dia: linha tracejada e data da coleta.
- **Ronda.** O que os vigias acharam desde a última visita, "Coletar agora" e "Decidir N perguntas".
- **Planilha.** Grupos na ordem de prioridade, abertas com subtotal, provadas recolhidas em
  "N provados". Colunas: nome, vencimento, valor, luz do banco, luz do documento.
- **Prova.** Painel da direita: as duas luzes explicadas, o que o vigia procura, a prévia, os cinco
  meses anteriores, "Já paguei", "Não é este, desfazer", "Ajustar vigia".
- Setas trocam o ciclo; não há mês civil.
- As cores saem dos tokens (`hero_*`, `aviso*`, `ouro`), para valer nos temas todos.

## 5. F4 — Decidir e Sem dono

- **Decidir** cobre a janela. Documento ou movimento à esquerda, pergunta à direita, respostas de
  1 a 4. `Z` desfaz, `Espaço` põe no fim da fila, `Esc` sai. Barra de progresso no alto.
- Respostas por motivo:
  - Empate: qual candidato, "nenhum";
  - Fora da faixa: "sim, só neste mês", "sim, e alargue a faixa", "não é";
  - Divergência: "vale o banco", "vale o que informei", "abrir a prova";
  - Sem dono: "compromisso novo, uma vez só", "compromisso que se repete", "ligar a um que já
    existe", "não é meu";
  - Rascunho: "ativar", "ajustar antes", "descartar". Na estreia, os certeiros (todos os meses, sem
    empate) aparecem juntos: "Ativar os N certeiros".
- **Sem dono** é a lista desses documentos e substitui a Caixa de entrada.

## 6. F5 — Três lugares, Oficina e barra única

- Menu: Ciclo, Sem dono (com contagem), Dinheiro (Contas, Movimentações, Dívidas) e Oficina.
- **Ctrl+K** abre a barra. Ela resolve localmente lugares, compromissos e "paguei X"; o resto vai à
  Rita, com as regras do Hub: aplica o que fica a conferir, propõe o que vira fato.
- Toda tela que saiu do menu e ainda não tem substituta é alcançada pela barra e pela Oficina.

## 7. F6 — Hub

O card do ciclo mostra "N para decidir". O detalhe traz a pergunta e as respostas de §5, sem saldo
bancário e com a máscara de privacidade de sempre. `responder` é idempotente pelo id da pergunta.

## 8. Aceite

- [ ] Sem ninguém pedir, uma transação nova na Pluggy concilia o compromisso dela em até 4 h.
- [ ] Fonte parada aparece como cega, com os dias, na linha e na Oficina.
- [ ] Dois Pix iguais nunca são escolhidos pelo motor; viram pergunta.
- [ ] Desfazer uma conciliação do vigia não é refeito na rodada seguinte.
- [ ] Rodar o motor duas vezes seguidas não muda nada na segunda.
- [ ] Nada vencido antes do início do acompanhamento pesa nos totais.
- [ ] Decidir se faz inteiro pelo teclado.
- [ ] `sbf --demonstracao` mostra todas as telas com dados fictícios.
- [ ] Testes, clippy e fmt passam; nenhum teste toca o cofre real.
