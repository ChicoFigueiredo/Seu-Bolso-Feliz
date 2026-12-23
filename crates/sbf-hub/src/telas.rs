//! As Telas do SBF no Hub: funções puras que viram o JSON do contrato do SDK (0.7 mais as
//! extensões do 0.8: `group.order/home/edge/extend`, `section.collapsed/summary` e seção dentro de
//! seção). Dinheiro entra em centavos e só o `metric.value` sai em reais. Sem relógio, sem rede,
//! sem banco: o instante vem em [`Carimbo`].
//!
//! O SBF publica **um card por ciclo** (`ciclo-AAAA-MM`, todos do grupo `ciclos`) e um detalhe por
//! ocorrência. "Falta pagar" é de UM ciclo: uma ocorrência em atraso de um ciclo anterior conta
//! no card dela.
//!
//! Nada aqui leva CPF, CNPJ, conta, chave Pix nem ID do Pix: a [`LinhaDoHub`] não tem esses campos
//! e os textos livres (nome, centro, grupo) são o que o usuário escreveu, sempre mascarados.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use sbf_livro::{Ciclo, Data, DiaDeCorte};

use crate::decidir::{TELA_DECIDIR, telas_das_decisoes};
use crate::despacho::{ACAO_DESFAZER_PAUSA, ACAO_PAGUEI_MARCADOS, ACAO_PAUSAR, ACAO_RETOMAR};
use crate::formato::{brl, cortar, dia_mes, dia_mes_ano, hora_minuto, iso_utc};
use crate::plano::{
    EntradasDoHub, ErroDoPlano, EstadoDaLinha, LinhaDoHub, NaturezaDaLinha, PagamentoDoHub,
    PainelDaRita, PausaDaLinha, PlanoDoHub, PropostaDoHub, ProvaDoHub, SituacaoDaOrdem,
    VisaoDoCiclo,
};
use crate::privacidade::mascarar_texto;

/// O id do grupo (Submódulo) dos cards de ciclo.
pub const GRUPO_DOS_CICLOS: &str = "ciclos";
/// O `actionId` que o app manda perto da borda do carrossel (`group.extend`).
pub const ACAO_CARREGAR_CICLOS: &str = "carregar-ciclos";
/// O `screenId` da Tela de propostas da Rita.
pub const TELA_PROPOSTAS: &str = "propostas";
/// O texto do botão de envio do campo de ordem (`search.submitLabel`, 1 a 24 caracteres); sem ele
/// o app mostraria "Buscar".
pub const ROTULO_DO_ENVIO_DA_ORDEM: &str = "Mandar para a Rita";
/// O `placeholder` do campo de ordem.
pub const PLACEHOLDER_DA_ORDEM: &str = "Diga o que pagou ou pergunte";
/// Quantas propostas abertas a Tela mostra por vez (o resto aparece depois de decidir).
pub const MAXIMO_DE_PROPOSTAS: usize = 12;
/// Quantas alterações da Rita a Tela lista para desfazer.
pub const MAXIMO_DE_APLICADAS: usize = 10;
/// Quantos rascunhos de padrão recentes a Tela mostra.
pub const MAXIMO_DE_RASCUNHOS: usize = 5;
/// Quantas perguntas abertas a Tela mostra.
pub const MAXIMO_DE_PERGUNTAS: usize = 5;
/// Quantas ordens recentes a Tela mostra.
pub const MAXIMO_DE_ORDENS: usize = 5;
/// O `id` do componente do rodapé: fora da chave de conteúdo (a hora de leitura anda sozinha).
pub const ID_DO_RODAPE: &str = "rodape";
const ID_DAS_SAIDAS: &str = "saidas";
const ID_DAS_PAUSADAS: &str = "pausadas";
/// Quantos itens cabem numa lista (limite do SDK).
pub const MAXIMO_POR_LISTA: usize = 100;
/// Quantas Telas de detalhe a ponte mantém publicadas no máximo (cache por uso recente; o Gateway
/// aceita 300 Telas por plugin).
pub const MAXIMO_DE_DETALHES: usize = 150;
/// Quantos itens um checklist de "Paguei os marcados" leva: o param da ação tem 200 caracteres e
/// cada id tem 14.
pub const MARCADOS_POR_CHECKLIST: usize = 12;
/// Quantos ciclos de cada lado do corrente a ponte publica de início, e quantos uma ação
/// `carregar-ciclos` publica.
pub const CICLOS_POR_LADO: i32 = 6;

/// De que versão e instante é a Tela.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carimbo {
    /// A `version` (relógio em ms, crescente).
    pub versao: i64,
    /// Quando foi lida, em ms Unix.
    pub agora_ms: i64,
}

/// De que lado do carrossel é a borda de um card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Borda {
    /// Não há ciclo antes deste.
    Primeira,
    /// Não há ciclo depois deste.
    Ultima,
}

/// O lugar de um card no carrossel dos ciclos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LugarNoCarrossel {
    /// O carrossel abre neste card (só o do ciclo corrente).
    pub home: bool,
    /// O card é a borda do carrossel.
    pub borda: Option<Borda>,
}

/// A `order` do card de um ciclo: `ano * 12 + (mês - 1)` do início do ciclo.
#[must_use]
pub fn ordem_do_ciclo(c: &Ciclo) -> i64 {
    i64::from(c.inicio.ano) * 12 + i64::from(c.inicio.mes) - 1
}

/// O ciclo `n` ciclos depois (ou antes, se `n` é negativo) de `base`.
#[must_use]
pub fn ciclo_a(base: Ciclo, n: i32) -> Ciclo {
    let mut c = base;
    for _ in 0..n.unsigned_abs() {
        c = if n > 0 { c.seguinte() } else { c.anterior() };
    }
    c
}

/// O ciclo de uma `order` (o inverso de [`ordem_do_ciclo`]).
#[must_use]
pub fn ciclo_da_ordem(ordem: i64) -> Option<Ciclo> {
    let ano = i32::try_from(ordem.div_euclid(12)).ok()?;
    let mes = u8::try_from(ordem.rem_euclid(12) + 1).ok()?;
    (1..=9999)
        .contains(&ano)
        .then(|| Ciclo::do_mes(ano, mes, DiaDeCorte::PADRAO))
}

/// O `screenId` do card de um ciclo: `ciclo-AAAA-MM`.
#[must_use]
pub fn id_da_tela_do_ciclo(c: &Ciclo) -> String {
    format!("ciclo-{}", c.nome())
}

/// O ciclo de um `screenId` `ciclo-AAAA-MM`.
#[must_use]
pub fn ciclo_da_tela(id: &str) -> Option<Ciclo> {
    let c = ciclo_do_nome(id.strip_prefix("ciclo-")?)?;
    (id_da_tela_do_ciclo(&c) == id).then_some(c)
}

/// O ciclo de uma `AAAA-MM` (o param `ciclo` do campo de ordem).
#[must_use]
pub fn ciclo_do_nome(nome: &str) -> Option<Ciclo> {
    // Ano de 1 a 9999, só dígitos: o resto nem chega à aritmética de datas.
    let ano_ok = nome
        .get(..4)
        .is_some_and(|a| a.bytes().all(|b| b.is_ascii_digit()) && a != "0000");
    if !ano_ok {
        return None;
    }
    let c = Ciclo::do_nome(nome, DiaDeCorte::PADRAO)?;
    (c.nome() == nome).then_some(c)
}

/// Onde uma linha cai no card do ciclo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Secao {
    /// Em atraso (venceu e falta pagar).
    Atraso,
    /// Vence hoje.
    Hoje,
    /// Próximas.
    Proximas,
    /// Pagas no ciclo.
    Pagas,
}

impl Secao {
    const fn status(self) -> &'static str {
        match self {
            Self::Atraso => "critical",
            Self::Hoje => "attention",
            Self::Proximas => "neutral",
            Self::Pagas => "ok",
        }
    }
}

/// Uma linha já paga: falta zero e havia o que pagar (ou foi informado algo).
fn esta_paga(l: &LinhaDoHub) -> bool {
    l.falta == 0 && (l.previsto.is_some() || l.informado > 0 || l.conciliado > 0)
}

/// Sem previsto e sem pagamento: não há valor para informar. A linha aparece como "sem valor
/// definido" (o detalhe continua aberto) e não entra no checklist "Paguei os marcados".
fn sem_valor(l: &LinhaDoHub) -> bool {
    l.previsto.is_none() && l.informado == 0 && l.conciliado == 0
}

/// O que se pagou da linha: o maior entre o informado e o conciliado.
fn pago_da_linha(l: &LinhaDoHub) -> i64 {
    l.informado.max(l.conciliado)
}

/// Em que seção cai uma linha de um ciclo.
#[must_use]
pub fn secao_de(l: &LinhaDoHub, hoje: Data) -> Secao {
    if esta_paga(l) {
        Secao::Pagas
    } else if l.vencimento < hoje || l.estado == EstadoDaLinha::EmAtraso {
        Secao::Atraso
    } else if l.vencimento == hoje {
        Secao::Hoje
    } else {
        Secao::Proximas
    }
}

/// Os números do card de um ciclo (e do resumo das 8h, que usa o ciclo corrente).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Totais {
    /// Falta pagar do ciclo, centavos.
    pub falta: i64,
    /// O previsto somado (`max` da barra).
    pub previsto: i64,
    /// Falta pagar do que está em atraso.
    pub em_atraso: i64,
    /// Quantas ocorrências em atraso.
    pub em_atraso_n: usize,
    /// Falta pagar do que vence hoje.
    pub vence_hoje: i64,
    /// Quantas vencem hoje.
    pub vence_hoje_n: usize,
    /// Informados, a conferir.
    pub a_conferir: i64,
    /// Alguma linha em aberto (falta pagar) sem valor confirmado: o total é estimativa.
    pub estimativa: bool,
    /// Falta pagar do que venceu sem o banco para confirmar (luz cega): não conta como atraso.
    pub sem_coleta: i64,
}

/// Soma as saídas de UM ciclo (D7, revisão de 2026-12-02: nada de atrasadas de antes).
#[must_use]
pub fn totais(v: &VisaoDoCiclo, hoje: Data) -> Totais {
    let mut t = Totais::default();
    for l in &v.linhas {
        t.falta += l.falta;
        t.previsto += l.previsto.unwrap_or(0);
        t.a_conferir += l.a_conferir;
        // Só o que ainda está em aberto pesa: falta pagar, ou nem valor tem e ninguém pagou. O
        // valor incerto de uma ocorrência já paga não torna o total uma estimativa.
        let em_aberto =
            l.falta > 0 || (l.previsto.is_none() && l.informado == 0 && l.conciliado == 0);
        t.estimativa |= l.sem_valor_confirmado && em_aberto;
        match secao_de(l, hoje) {
            Secao::Atraso if l.banco_cego.is_some() => t.sem_coleta += l.falta,
            Secao::Atraso => {
                t.em_atraso += l.falta;
                t.em_atraso_n += 1;
            }
            Secao::Hoje => {
                t.vence_hoje += l.falta;
                t.vence_hoje_n += 1;
            }
            Secao::Proximas | Secao::Pagas => {}
        }
    }
    t
}

fn so_seguro(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(crate) fn hash16(id: &str) -> String {
    Sha256::digest(id.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// O `id` de um componente a partir de um id do plano (`^[A-Za-z0-9_-]{1,64}$`).
#[must_use]
pub fn id_de_componente(id: &str) -> String {
    if so_seguro(id) {
        id.to_owned()
    } else {
        format!("x{}", hash16(id))
    }
}

/// O `screenId` da Tela de detalhe de uma ocorrência: `oc-AAAAMM-<hash>` (`^[a-z][a-z0-9-]{0,63}$`).
/// O ciclo vai no id para o `abrir-tela` achar a ocorrência lendo só aquele ciclo, sem depender de
/// nada em memória.
#[must_use]
pub fn id_da_tela_da_ocorrencia(ciclo: &Ciclo, id: &str) -> String {
    format!(
        "oc-{:04}{:02}-{}",
        ciclo.inicio.ano,
        ciclo.inicio.mes,
        hash16(id)
    )
}

/// O `screenId` do detalhe de uma linha: o ciclo é o do vencimento (a visão de um ciclo traz as
/// ocorrências que vencem nele).
#[must_use]
pub fn id_da_tela_da_linha(l: &LinhaDoHub) -> String {
    id_da_tela_da_ocorrencia(&Ciclo::da_data(l.vencimento, DiaDeCorte::PADRAO), &l.id)
}

/// O ciclo de um `screenId` de detalhe `oc-AAAAMM-<16 hexadecimais>`; qualquer outro formato
/// (inclusive o antigo `ocorrencia-...`) dá `None`.
#[must_use]
pub fn ciclo_da_tela_da_ocorrencia(id: &str) -> Option<Ciclo> {
    let resto = id.strip_prefix("oc-")?;
    let (ano_mes, hash) = resto.split_once('-')?;
    let numeros = ano_mes.len() == 6 && ano_mes.bytes().all(|b| b.is_ascii_digit());
    let hex = hash.len() == 16 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !numeros || !hex {
        return None;
    }
    let ano: i32 = ano_mes[..4].parse().ok()?;
    let mes: u8 = ano_mes[4..].parse().ok()?;
    ((1..=9999).contains(&ano) && (1..=12).contains(&mes))
        .then(|| Ciclo::do_mes(ano, mes, DiaDeCorte::PADRAO))
}

fn rotulo_do_estado(e: EstadoDaLinha) -> &'static str {
    match e {
        EstadoDaLinha::Prevista => "prevista",
        EstadoDaLinha::Parcial => "paga em parte",
        EstadoDaLinha::PagoInformado => "pago informado, a conferir",
        EstadoDaLinha::Conciliada => "conciliada",
        EstadoDaLinha::EmAtraso => "em atraso",
        EstadoDaLinha::Adiada => "adiada",
        EstadoDaLinha::Pausada => "pausada",
    }
}

fn reais(centavos: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let r = centavos as f64 / 100.0;
    r
}

/// A frase da luz cega, para a linha que ainda está em aberto e já venceu (ou vence hoje).
fn frase_do_banco_cego(l: &LinhaDoHub, secao: Secao) -> Option<String> {
    if !matches!(secao, Secao::Atraso | Secao::Hoje) {
        return None;
    }
    Some(match l.banco_cego?.dias {
        Some(n) => format!("banco sem coleta há {n} dias"),
        None => "banco nunca coletado".to_owned(),
    })
}

fn subtitulo(l: &LinhaDoHub, secao: Secao) -> String {
    let mut partes = vec![format!("vence {}", dia_mes(l.vencimento))];
    partes.extend(frase_do_banco_cego(l, secao));
    if secao != Secao::Pagas && sem_valor(l) {
        partes.push("sem valor definido".to_owned());
        return cortar(&partes.join(" · "), 200);
    }
    match l.previsto {
        Some(p) => partes.push(format!("previsto {}", brl(p))),
        None => partes.push("valor a confirmar".to_owned()),
    }
    if secao == Secao::Pagas {
        partes.push("pago".to_owned());
        if l.a_conferir > 0 {
            partes.push("a conferir".to_owned());
        }
    } else {
        partes.push(format!("falta {}", brl(l.falta)));
        if l.a_conferir > 0 {
            partes.push(format!("{} a conferir", brl(l.a_conferir)));
        }
    }
    cortar(&partes.join(" · "), 200)
}

fn item_da_lista(l: &LinhaDoHub, secao: Secao) -> Value {
    json!({
        "id": id_de_componente(&l.id),
        "title": cortar(&mascarar_texto(&l.nome), 120),
        "subtitle": subtitulo(l, secao),
        "status": if secao == Secao::Atraso && l.banco_cego.is_some() {
            Secao::Hoje.status()
        } else {
            secao.status()
        },
        "trailing": cortar(&if secao == Secao::Pagas { "pago".to_owned() } else { brl(l.falta) }, 40),
        "screenId": id_da_tela_da_linha(l),
    })
}

pub(crate) fn cabecalho(titulo: &str, c: Carimbo) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("schemaVersion".into(), json!(1));
    m.insert("title".into(), json!(cortar(&mascarar_texto(titulo), 80)));
    m.insert("version".into(), json!(c.versao));
    m.insert("generatedAt".into(), json!(iso_utc(c.agora_ms)));
    m
}

fn plural(n: usize, singular: &str, plural: &str) -> String {
    format!("{n} {}", if n == 1 { singular } else { plural })
}

/// O campo de ordem (`search` com ditado): a ordem vai à fila da Rita e a resposta é na hora.
fn campo_de_ordem(ocorrencia: Option<&str>) -> Value {
    let mut c = json!({
        "type": "search", "id": "ordem", "actionId": "ordem",
        "placeholder": PLACEHOLDER_DA_ORDEM, "dictation": true, "durable": true,
        "submitLabel": ROTULO_DO_ENVIO_DA_ORDEM,
    });
    if let Some(o) = ocorrencia {
        c["params"] = json!({"ocorrencia": o});
    }
    c
}

/// O campo de ordem de um card de ciclo: a ordem leva o ciclo (`AAAA-MM`) como contexto.
fn campo_de_ordem_do_ciclo(ciclo: &Ciclo) -> Value {
    let mut c = campo_de_ordem(None);
    c["params"] = json!({"ciclo": ciclo.nome()});
    c
}

/// O item que abre a Tela de propostas: só quando a Rita deixou algo (propostas, perguntas ou o
/// que dizer sobre as ordens recentes).
fn secao_da_rita(painel: &PainelDaRita) -> Option<Value> {
    if painel.vazio() {
        return None;
    }
    let (propostas, perguntas) = painel.a_decidir();
    let (titulo, subtitulo, status) = if propostas + perguntas > 0 {
        (
            format!(
                "{} e {} da Rita",
                plural(propostas, "proposta", "propostas"),
                plural(perguntas, "pergunta", "perguntas")
            ),
            "Toque para aprovar, descartar ou responder".to_owned(),
            "attention",
        )
    } else {
        let falhou = painel
            .ordens
            .iter()
            .any(|o| o.situacao == SituacaoDaOrdem::Falhou);
        (
            "Respostas da Rita".to_owned(),
            if falhou {
                "Alguma ordem não foi atendida: toque para ver".to_owned()
            } else {
                "Toque para ver o que a Rita fez".to_owned()
            },
            if falhou { "critical" } else { "neutral" },
        )
    };
    Some(json!({
        "type": "section", "id": "rita", "title": "Rita",
        "children": [{"type": "list", "id": "l-rita", "items": [{
            "id": "propostas", "title": titulo, "subtitle": subtitulo, "status": status,
            "screenId": TELA_PROPOSTAS,
        }]}],
    }))
}

/// O id curto (14 caracteres) de um item do checklist: 8 hexadecimais do id da ocorrência e 6 da
/// revisão que a Tela mostrava. A ação volta só com isto (o param tem 200 caracteres): quem a
/// atende acha a ocorrência pelo prefixo e sabe se ela mudou pela revisão.
#[must_use]
pub fn id_do_item_marcavel(ocorrencia: &str, revisao: &str) -> String {
    let rev: String = revisao.chars().take(6).collect();
    format!("{}{rev}", &hash16(ocorrencia)[..8])
}

/// O mesmo prefixo de 8 hexadecimais do id da ocorrência, para quem resolve o item de volta.
#[must_use]
pub fn prefixo_da_ocorrencia(ocorrencia: &str) -> String {
    hash16(ocorrencia)[..8].to_owned()
}

/// O que um item de checklist diz sobre a revisão: os 6 últimos caracteres do id.
#[must_use]
pub fn revisao_do_item(item: &str) -> &str {
    item.get(8..).unwrap_or_default()
}

fn linha_de_apoio(t: &Totais) -> String {
    let mut texto = format!(
        "{} em atraso · {} vencem hoje · {} informados, a conferir",
        brl(t.em_atraso),
        brl(t.vence_hoje),
        brl(t.a_conferir)
    );
    if t.sem_coleta > 0 {
        texto.push_str(&format!(" · {} sem coleta do banco", brl(t.sem_coleta)));
    }
    texto
}

/// A linha de entradas do ciclo: o salário à parte do resto, previsto e recebido.
fn texto_das_entradas(e: &EntradasDoHub) -> String {
    fn parte(rotulo: &str, previsto: i64, recebido: i64) -> Option<String> {
        if previsto == 0 && recebido == 0 {
            None
        } else if recebido >= previsto {
            Some(format!("{rotulo} recebido {}", brl(recebido)))
        } else if recebido == 0 {
            Some(format!("{rotulo} a receber {}", brl(previsto)))
        } else {
            Some(format!(
                "{rotulo} recebido {} de {}",
                brl(recebido),
                brl(previsto)
            ))
        }
    }
    let partes: Vec<String> = [
        parte("Salário", e.salario_previsto, e.salario_recebido),
        parte("outras", e.outras_previsto, e.outras_recebido),
    ]
    .into_iter()
    .flatten()
    .collect();
    if partes.is_empty() {
        "Entradas: nada previsto neste ciclo".to_owned()
    } else {
        format!("Entradas: {}", partes.join(" · "))
    }
}

/// Os itens em aberto de um grupo: um item de lista por linha, com o `screenId` do detalhe.
fn lista_de_abertas(
    id: &str,
    titulo: Option<&str>,
    linhas: &[&LinhaDoHub],
    hoje: Data,
    truncou: &mut usize,
) -> Value {
    let mut itens: Vec<Value> = linhas
        .iter()
        .map(|l| item_da_lista(l, secao_de(l, hoje)))
        .collect();
    if itens.len() > MAXIMO_POR_LISTA {
        let mais = itens.len() - (MAXIMO_POR_LISTA - 1);
        itens.truncate(MAXIMO_POR_LISTA - 1);
        itens.push(json!({"id": "mais", "title": format!("mais {mais}"), "status": "neutral"}));
        *truncou += mais;
    }
    let mut lista = json!({"type": "list", "id": id, "items": itens});
    if let Some(t) = titulo {
        lista["title"] = json!(cortar(&mascarar_texto(t), 80));
    }
    lista
}

/// Um checklist "Paguei os marcados" com até [`MARCADOS_POR_CHECKLIST`] itens em aberto, todos
/// desmarcados. O botão manda `{checklist, approve, reject}` com os ids de [`id_do_item_marcavel`].
fn checklist_dos_marcados(id: &str, grupo: &str, linhas: &[&LinhaDoHub]) -> Value {
    let itens: Vec<Value> = linhas
        .iter()
        .map(|l| {
            json!({
                "id": id_do_item_marcavel(&l.id, &l.revisao),
                "title": cortar(&mascarar_texto(&l.nome), 120),
                "subtitle": cortar(
                    &format!("vence {} · falta {}", dia_mes(l.vencimento), brl(l.falta)),
                    200,
                ),
                "checked": false,
            })
        })
        .collect();
    json!({
        "type": "checklist",
        "id": id,
        "title": "Paguei os marcados",
        "groups": [{"title": cortar(&mascarar_texto(grupo), 80), "items": itens}],
        "actionId": ACAO_PAGUEI_MARCADOS,
        "label": "Paguei os marcados",
        "confirm": "Informar o que falta de cada marcada como pago?",
    })
}

/// A seção de um grupo de saídas: o que falta (lista por subgrupo, mais o checklist) e, dentro
/// dela, uma seção recolhida com as pagas. Sem nada em aberto, o grupo inteiro vem recolhido.
fn secao_do_grupo(nome: &str, linhas: &[&LinhaDoHub], hoje: Data, truncou: &mut usize) -> Value {
    let chave = hash16(nome);
    let abertas: Vec<&LinhaDoHub> = linhas.iter().copied().filter(|l| !esta_paga(l)).collect();
    let pagas: Vec<&LinhaDoHub> = linhas.iter().copied().filter(|l| esta_paga(l)).collect();
    let falta: i64 = abertas.iter().map(|l| l.falta).sum();
    let pago: i64 = pagas.iter().map(|l| pago_da_linha(l)).sum();
    let mut filhos: Vec<Value> = Vec::new();

    // As abertas, uma lista por trecho de mesmo subgrupo (o subgrupo vira o título da lista).
    let mut trecho: Vec<&LinhaDoHub> = Vec::new();
    let mut n_listas = 0usize;
    let fechar = |trecho: &mut Vec<&LinhaDoHub>,
                  n: &mut usize,
                  filhos: &mut Vec<Value>,
                  truncou: &mut usize| {
        if let Some(primeira) = trecho.first() {
            filhos.push(lista_de_abertas(
                &format!("l-{chave}-{n}"),
                primeira.subgrupo.as_deref(),
                trecho,
                hoje,
                truncou,
            ));
            *n += 1;
            trecho.clear();
        }
    };
    for l in &abertas {
        if trecho.first().is_some_and(|p| p.subgrupo != l.subgrupo) {
            fechar(&mut trecho, &mut n_listas, &mut filhos, truncou);
        }
        trecho.push(l);
    }
    fechar(&mut trecho, &mut n_listas, &mut filhos, truncou);

    let marcaveis: Vec<&LinhaDoHub> = abertas.iter().copied().filter(|l| !sem_valor(l)).collect();
    for (i, parte) in marcaveis.chunks(MARCADOS_POR_CHECKLIST).enumerate() {
        filhos.push(checklist_dos_marcados(
            &format!("c-{chave}-{i}"),
            nome,
            parte,
        ));
    }

    if !pagas.is_empty() {
        let resumo = format!("{} pagas · {}", pagas.len(), brl(pago));
        let itens: Vec<Value> = pagas
            .iter()
            .take(MAXIMO_POR_LISTA)
            .map(|l| item_da_lista(l, Secao::Pagas))
            .collect();
        filhos.push(json!({
            "type": "section", "id": format!("p-{chave}"), "title": "Pagas",
            "collapsed": true, "summary": resumo,
            "children": [{"type": "list", "id": format!("lp-{chave}"), "items": itens}],
        }));
    }

    let resumo = if abertas.is_empty() {
        format!("tudo pago · {}", brl(pago))
    } else {
        format!("falta {} · {} em aberto", brl(falta), abertas.len())
    };
    json!({
        "type": "section", "id": format!("g-{chave}"),
        "title": cortar(&mascarar_texto(nome), 80),
        "collapsed": abertas.is_empty(),
        "summary": cortar(&resumo, 80),
        "children": filhos,
    })
}

/// A seção recolhida de uma natureza que não é saída de caixa (desconto em folha, passagem,
/// dentro da fatura): só informativa, sem toque nem checklist.
fn secao_de_outras(id: &str, titulo: &str, linhas: &[&LinhaDoHub]) -> Value {
    let total: i64 = linhas.iter().map(|l| l.previsto.unwrap_or(0)).sum();
    let itens: Vec<Value> = linhas
        .iter()
        .take(MAXIMO_POR_LISTA)
        .map(|l| {
            json!({
                "id": id_de_componente(&l.id),
                "title": cortar(&mascarar_texto(&l.nome), 120),
                "subtitle": cortar(
                    &format!(
                        "{} · {}",
                        dia_mes(l.vencimento),
                        l.previsto.map_or_else(|| "valor a confirmar".to_owned(), brl)
                    ),
                    200,
                ),
                "status": "neutral",
            })
        })
        .collect();
    json!({
        "type": "section", "id": id, "title": titulo, "collapsed": true,
        "summary": cortar(&format!("{} · {}", linhas.len(), brl(total)), 80),
        "children": [{"type": "list", "id": format!("l-{id}"), "items": itens}],
    })
}

/// O texto da pausa de uma linha: `Pausada desde 08/2026 — motivo`, com o fim (exclusivo) se tem.
fn texto_da_pausa(p: &PausaDaLinha) -> String {
    let mut t = format!("Pausada desde {}", p.desde);
    if let Some(ate) = &p.ate {
        t.push_str(&format!(" até {ate} (sem incluir {ate})"));
    }
    let motivo = mascarar_texto(p.motivo.trim());
    if !motivo.is_empty() {
        t.push_str(&format!(" — {motivo}"));
    }
    t
}

/// O item de uma pausada no card: nome, previsto, "a pagar R$ 0" e o motivo; o toque abre o
/// detalhe (sob demanda), onde o "Paguei" continua valendo.
fn item_de_pausada(l: &LinhaDoHub) -> Value {
    let mut partes = vec![format!("vence {}", dia_mes(l.vencimento))];
    partes.push(match l.previsto {
        Some(p) => format!("previsto {}", brl(p)),
        None => "valor a confirmar".to_owned(),
    });
    partes.push("a pagar R$ 0".to_owned());
    if let Some(p) = &l.pausa {
        let motivo = mascarar_texto(p.motivo.trim());
        if !motivo.is_empty() {
            partes.push(motivo);
        }
    }
    json!({
        "id": id_de_componente(&l.id),
        "title": cortar(&mascarar_texto(&l.nome), 120),
        "subtitle": cortar(&partes.join(" · "), 200),
        "status": "neutral",
        "trailing": "pausada",
        "screenId": id_da_tela_da_linha(l),
    })
}

/// A seção "Pausadas", de topo e recolhida, no fim do card: as saídas do ciclo suprimidas por
/// pausa, com o previsto (que fica) e a pagar zero. Não entram no Falta pagar nem no checklist.
fn secao_das_pausadas(pausadas: &[LinhaDoHub]) -> Option<Value> {
    if pausadas.is_empty() {
        return None;
    }
    let previsto: i64 = pausadas.iter().map(|l| l.previsto.unwrap_or(0)).sum();
    let mut itens: Vec<Value> = pausadas.iter().map(item_de_pausada).collect();
    if itens.len() > MAXIMO_POR_LISTA {
        let mais = itens.len() - (MAXIMO_POR_LISTA - 1);
        itens.truncate(MAXIMO_POR_LISTA - 1);
        itens.push(json!({"id": "mais", "title": format!("mais {mais}"), "status": "neutral"}));
    }
    Some(json!({
        "type": "section", "id": ID_DAS_PAUSADAS, "title": "Pausadas",
        "collapsed": true,
        "summary": cortar(
            &format!(
                "{} · {} previsto",
                plural(pausadas.len(), "pausada", "pausadas"),
                brl(previsto)
            ),
            80,
        ),
        "children": [{"type": "list", "id": "l-pausadas", "items": itens}],
    }))
}

fn agrupar_por_grupo(v: &VisaoDoCiclo) -> Vec<(String, Vec<&LinhaDoHub>)> {
    let mut grupos: Vec<(String, Vec<&LinhaDoHub>)> = Vec::new();
    for l in &v.linhas {
        match grupos.iter_mut().find(|(n, _)| *n == l.grupo) {
            Some((_, ls)) => ls.push(l),
            None => grupos.push((l.grupo.clone(), vec![l])),
        }
    }
    grupos
}

fn group_do_card(ciclo: &Ciclo, lugar: LugarNoCarrossel) -> Value {
    let mut g = json!({
        "id": GRUPO_DOS_CICLOS, "label": "Ciclos", "icon": "bolso",
        "order": ordem_do_ciclo(ciclo),
        "extend": {"actionId": ACAO_CARREGAR_CICLOS},
    });
    if lugar.home {
        g["home"] = json!(true);
    }
    match lugar.borda {
        Some(Borda::Primeira) => g["edge"] = json!("first"),
        Some(Borda::Ultima) => g["edge"] = json!("last"),
        None => {}
    }
    g
}

/// O card de um ciclo, `ciclo-AAAA-MM`, sem nada da Rita para mostrar (só o campo de ordem).
#[must_use]
pub fn tela_do_ciclo(v: &VisaoDoCiclo, lugar: LugarNoCarrossel, hoje: Data, c: Carimbo) -> Value {
    tela_do_ciclo_com(v, &PainelDaRita::default(), lugar, hoje, c)
}

/// O card de um ciclo, `ciclo-AAAA-MM`: o total que falta pagar DAQUELE ciclo, as entradas, o campo
/// de ordem (a Rita recebe o ciclo), a Rita se deixou algo e as saídas por grupo na ordem do
/// usuário.
#[must_use]
pub fn tela_do_ciclo_com(
    v: &VisaoDoCiclo,
    painel: &PainelDaRita,
    lugar: LugarNoCarrossel,
    hoje: Data,
    c: Carimbo,
) -> Value {
    tela_do_ciclo_decidindo(v, painel, 0, lugar, hoje, c)
}

/// Como [`tela_do_ciclo_com`], e com a linha "N para decidir" quando há perguntas dos vigias. Ela
/// só aparece no card do ciclo corrente (`lugar.home`).
#[must_use]
pub fn tela_do_ciclo_decidindo(
    v: &VisaoDoCiclo,
    painel: &PainelDaRita,
    para_decidir: usize,
    lugar: LugarNoCarrossel,
    hoje: Data,
    c: Carimbo,
) -> Value {
    let t = totais(v, hoje);
    let band = if t.em_atraso > 0 {
        "critical"
    } else if t.vence_hoje > 0 || t.sem_coleta > 0 {
        "attention"
    } else {
        "ok"
    };
    let rotulo = if t.estimativa {
        "Falta pagar (estimativa)"
    } else {
        "Falta pagar"
    };
    let mut metrica = json!({
        "type": "metric", "id": "total", "label": rotulo,
        "value": reais(t.falta), "unit": "R$", "band": band,
    });
    if t.previsto > 0 {
        metrica["max"] = json!(reais(t.previsto));
    }
    let periodo = format!("{} a {}", dia_mes(v.ciclo.inicio), dia_mes(v.ciclo.fim));
    let mut componentes = vec![
        json!({
            "type": "text", "id": "titulo", "style": "title",
            "text": format!("Ciclo {} · {periodo}", v.ciclo.nome()),
        }),
        metrica,
        json!({"type": "text", "id": "apoio", "style": "caption", "text": linha_de_apoio(&t)}),
        json!({
            "type": "text", "id": "entradas", "style": "caption",
            "text": cortar(&texto_das_entradas(&v.entradas), 300),
        }),
    ];
    if lugar.home && para_decidir > 0 {
        componentes.push(json!({"type": "list", "id": "l-decidir", "items": [{
            "id": TELA_DECIDIR,
            "title": format!("{para_decidir} para decidir"),
            "status": "attention",
            "screenId": TELA_DECIDIR,
        }]}));
    }
    componentes.push(campo_de_ordem_do_ciclo(&v.ciclo));
    componentes.extend(secao_da_rita(painel));

    let mut truncou = 0usize;
    let grupos = agrupar_por_grupo(v);
    if grupos.is_empty() {
        componentes.push(
            json!({"type": "text", "id": "vazio", "text": "Nenhuma saída prevista neste ciclo"}),
        );
    } else {
        // "Saídas" é só um título: o contrato 0.8 aceita uma seção dentro de seção, não três
        // níveis. Os grupos são seções de topo e as pagas ficam aninhadas dentro do grupo.
        componentes
            .push(json!({"type": "text", "id": ID_DAS_SAIDAS, "style": "title", "text": "Saídas"}));
        for (nome, linhas) in &grupos {
            componentes.push(secao_do_grupo(nome, linhas, hoje, &mut truncou));
        }
    }
    for (id, titulo, natureza) in [
        (
            "descontos",
            "Descontos em folha",
            NaturezaDaLinha::DescontoEmFolha,
        ),
        (
            "passagem",
            "Dinheiro de passagem",
            NaturezaDaLinha::Passagem,
        ),
        (
            "fatura",
            "Compras dentro da fatura",
            NaturezaDaLinha::DentroDaFatura,
        ),
    ] {
        let linhas: Vec<&LinhaDoHub> = v.outras.iter().filter(|l| l.natureza == natureza).collect();
        if !linhas.is_empty() {
            componentes.push(secao_de_outras(id, titulo, &linhas));
        }
    }
    // As pausadas ficam no fim do card, recolhidas: não são o que falta pagar.
    componentes.extend(secao_das_pausadas(&v.pausadas));
    let mut rodape = format!("lida às {}", hora_minuto(c.agora_ms));
    if truncou > 0 {
        rodape.push_str(&format!(" · mais {truncou} na janela do computador"));
    }
    componentes.push(json!({
        "type": "text", "id": ID_DO_RODAPE, "style": "caption", "text": rodape,
    }));
    let mut tela = cabecalho(&format!("Ciclo {}", v.ciclo.nome()), c);
    tela.insert("screenId".into(), json!(id_da_tela_do_ciclo(&v.ciclo)));
    tela.insert("group".into(), group_do_card(&v.ciclo, lugar));
    tela.insert("components".into(), Value::Array(componentes));
    Value::Object(tela)
}

fn rotulo_da_prova(tipo: &str) -> String {
    match tipo {
        "comprovante" => "Comprovante".to_owned(),
        "pluggy" => "Pluggy".to_owned(),
        "extrato" => "Extrato".to_owned(),
        outro => cortar(&mascarar_texto(outro), 40),
    }
}

fn item_de_pagamento(p: &PagamentoDoHub) -> Value {
    json!({
        "id": id_de_componente(&p.id),
        "title": brl(p.valor),
        "subtitle": format!("{} · {}", dia_mes(p.data), mascarar_texto(&p.origem)),
        "status": "ok",
    })
}

fn item_de_prova(i: usize, p: &ProvaDoHub) -> Value {
    let mut sub = dia_mes(p.data);
    if let Some(v) = p.valor {
        sub.push_str(&format!(" · {}", brl(v)));
    }
    json!({
        "id": format!("prova-{i}"),
        "title": rotulo_da_prova(&p.tipo),
        "subtitle": sub,
        "status": "neutral",
    })
}

fn acao_de_desfazer(l: &LinhaDoHub, p: &PagamentoDoHub, rotulo: &str) -> Value {
    json!({
        "type": "action",
        "id": format!("desfazer-{}", id_de_componente(&p.id)),
        "actionId": "desfazer",
        "label": cortar(rotulo, 40),
        "style": "danger",
        "durable": true,
        "confirm": format!("Desfazer o pagamento de {} em {}?", brl(p.valor), dia_mes(p.data)),
        "params": {"ocorrencia": l.id, "revisao": l.revisao, "pagamento": p.id},
    })
}

/// A data que o formulário "Paguei" sugere: o vencimento se o ciclo da ocorrência já terminou,
/// hoje no ciclo corrente (e a data máxima é sempre hoje).
#[must_use]
pub fn data_sugerida(l: &LinhaDoHub, hoje: Data) -> Data {
    let passou = Ciclo::da_data(l.vencimento, DiaDeCorte::PADRAO).fim < hoje;
    if passou { l.vencimento.min(hoje) } else { hoje }
}

/// O valor que leva o informado até o previsto (previsto − informado): é o que o "Paguei os
/// marcados" grava e o que o formulário sugere. Zero sem o que pagar ou sem previsto.
#[must_use]
pub fn valor_a_informar(l: &LinhaDoHub) -> i64 {
    if l.falta <= 0 {
        return 0;
    }
    l.previsto.map_or(0, |p| (p - l.informado).max(0))
}

fn formulario_paguei(l: &LinhaDoHub, hoje: Data) -> Value {
    let mut valor = json!({
        "name": "valor", "label": "Valor", "kind": "money", "min": 1, "max": 100_000_000,
    });
    let a_informar = valor_a_informar(l);
    if a_informar > 0 {
        valor["initial"] = json!(a_informar);
    }
    json!({
        "type": "form",
        "id": format!("paguei-{}", curto(&l.id)),
        "actionId": "paguei",
        "submitLabel": "Registrar",
        "durable": true,
        "params": {"ocorrencia": l.id, "revisao": l.revisao},
        "fields": [
            valor,
            {"name": "data", "label": "Data", "kind": "date", "initial": data_sugerida(l, hoje).to_string(), "max": hoje.to_string()},
        ],
    })
}

/// "Pausar daqui para frente" vale para a ocorrência sem pagamento e que não está pausada.
fn pode_pausar(l: &LinhaDoHub) -> bool {
    // Com algum pagamento (paga, a conferir, parcial ou conciliada) o plano recusa: a pausa é do
    // mês seguinte em diante.
    l.estado != EstadoDaLinha::Pausada && l.informado == 0 && l.conciliado == 0
}

/// O formulário "Pausar daqui para frente": motivo opcional e uma confirmação. É decisão direta do
/// usuário (sem proposta da Rita); o plano confere a revisão.
fn formulario_pausar(l: &LinhaDoHub) -> Value {
    json!({
        "type": "form",
        "id": format!("pausar-{}", curto(&l.id)),
        "actionId": ACAO_PAUSAR,
        "submitLabel": "Pausar daqui para frente",
        "durable": true,
        "confirm": "Pausar este compromisso daqui para frente? Fica o previsto e o a pagar vira R$ 0.",
        "params": {"ocorrencia": l.id, "revisao": l.revisao},
        "fields": [
            {"name": "motivo", "label": "Motivo", "kind": "text", "required": false, "maxLength": 200},
        ],
    })
}

/// O botão "Desfazer a pausa" de uma ocorrência cuja pausa começa no mês dela.
fn acao_de_desfazer_pausa(l: &LinhaDoHub) -> Value {
    json!({
        "type": "action",
        "id": format!("desfazer-pausa-{}", curto(&l.id)),
        "actionId": ACAO_DESFAZER_PAUSA,
        "label": "Desfazer a pausa",
        "style": "secondary",
        "durable": true,
        "confirm": "Desfazer a pausa? O compromisso volta a gerar o que pagar a partir deste mês.",
        "params": {"ocorrencia": l.id, "revisao": l.revisao},
    })
}

/// O botão "Retomar a partir deste mês" de uma ocorrência pausada.
fn acao_de_retomar(l: &LinhaDoHub) -> Value {
    json!({
        "type": "action",
        "id": format!("retomar-{}", curto(&l.id)),
        "actionId": ACAO_RETOMAR,
        "label": "Retomar a partir deste mês",
        "style": "secondary",
        "durable": true,
        "confirm": "Retomar este compromisso a partir deste mês? Ele volta a gerar o que pagar.",
        "params": {"ocorrencia": l.id, "revisao": l.revisao},
    })
}

fn curto(id: &str) -> String {
    if so_seguro(id) && id.len() <= 40 {
        id.to_owned()
    } else {
        hash16(id)
    }
}

/// A Tela de detalhe de uma ocorrência, `oc-AAAAMM-<hash>`, sem nada da Rita para mostrar.
#[must_use]
pub fn tela_ocorrencia(l: &LinhaDoHub, hoje: Data, c: Carimbo) -> Value {
    tela_ocorrencia_com(l, &PainelDaRita::default(), hoje, c)
}

/// A Tela de detalhe de uma ocorrência, `oc-AAAAMM-<hash>`, com o campo de ordem (a Rita recebe a
/// ocorrência) e o item que abre a Tela de propostas, se há algo.
#[must_use]
pub fn tela_ocorrencia_com(l: &LinhaDoHub, painel: &PainelDaRita, hoje: Data, c: Carimbo) -> Value {
    let secao = secao_de(l, hoje);
    let cego = frase_do_banco_cego(l, secao);
    let band = match secao {
        Secao::Atraso if cego.is_some() => "attention",
        Secao::Atraso => "critical",
        Secao::Hoje => "attention",
        _ => "ok",
    };
    let mut resumo = format!("Vence {}", dia_mes_ano(l.vencimento));
    if let Some(centro) = &l.centro {
        resumo.push_str(&format!(
            " · centro {}",
            cortar(&mascarar_texto(centro), 40)
        ));
    }
    match l.previsto {
        Some(p) => resumo.push_str(&format!(" · previsto {}", brl(p))),
        None => resumo.push_str(" · valor ainda não confirmado (estimativa)"),
    }
    let sem_valor_definido = sem_valor(l) && l.estado != EstadoDaLinha::Pausada;
    let mut metrica = if sem_valor_definido {
        // Sem previsto não há o que dizer de falta nem de atraso: nada de faixa crítica.
        json!({
            "type": "metric", "id": "falta", "label": "Falta pagar: sem valor definido",
            "value": 0, "caption": "Informe o valor ao registrar o pagamento",
        })
    } else if l.estado == EstadoDaLinha::Pausada {
        // Pausada não está paga: nada de faixa de "ok" nem de barra. O texto da pausa diz o estado.
        json!({
            "type": "metric", "id": "falta", "label": "Falta pagar",
            "value": 0, "unit": "R$", "caption": "pausada: fica o previsto e o a pagar é zero",
        })
    } else {
        json!({
            "type": "metric", "id": "falta", "label": "Falta pagar",
            "value": reais(l.falta), "unit": "R$", "band": band,
        })
    };
    if let Some(p) = l.previsto.filter(|p| *p > 0)
        && l.estado != EstadoDaLinha::Pausada
    {
        metrica["max"] = json!(reais(p));
    }
    let mut componentes = vec![json!({"type": "text", "id": "resumo", "text": resumo})];
    if let Some(p) = &l.pausa {
        componentes.push(json!({
            "type": "text", "id": "pausa", "style": "caption",
            "text": cortar(&texto_da_pausa(p), 300),
        }));
    }
    componentes.extend([
        metrica,
        json!({
            "type": "text", "id": "situacao", "style": "caption",
            "text": format!(
                "{} · informado {} · conciliado {}",
                match &cego {
                    _ if sem_valor_definido => "sem valor definido".to_owned(),
                    Some(f) if matches!(l.estado, EstadoDaLinha::EmAtraso | EstadoDaLinha::Prevista) => {
                        f.clone()
                    }
                    Some(f) => format!("{} · {f}", rotulo_do_estado(l.estado)),
                    None => rotulo_do_estado(l.estado).to_owned(),
                },
                brl(l.informado),
                brl(l.conciliado)
            ),
        }),
    ]);

    if !l.pagamentos.is_empty() {
        let itens: Vec<Value> = l.pagamentos.iter().map(item_de_pagamento).collect();
        let mut filhos = vec![json!({"type": "list", "id": "l-pagamentos", "items": itens})];
        if l.pagamentos.len() > 1 {
            for p in l.pagamentos.iter().filter(|p| p.desfazivel) {
                filhos.push(acao_de_desfazer(
                    l,
                    p,
                    &format!("Desfazer {} de {}", brl(p.valor), dia_mes(p.data)),
                ));
            }
        }
        componentes.push(json!({
            "type": "section", "id": "pagamentos", "title": "Pagamentos informados", "children": filhos,
        }));
    }

    if !l.provas.is_empty() {
        let itens: Vec<Value> = l
            .provas
            .iter()
            .enumerate()
            .map(|(i, p)| item_de_prova(i, p))
            .collect();
        componentes.push(json!({
            "type": "section", "id": "provas", "title": "Provas",
            "children": [{"type": "list", "id": "l-provas", "items": itens}],
        }));
    }

    if l.estado != EstadoDaLinha::Conciliada {
        componentes.push(formulario_paguei(l, hoje));
    }
    if pode_pausar(l) {
        componentes.push(formulario_pausar(l));
    }
    if let Some(p) = &l.pausa {
        componentes.push(if p.comeca_neste_mes {
            acao_de_desfazer_pausa(l)
        } else {
            acao_de_retomar(l)
        });
    }
    let mut ordem = campo_de_ordem(Some(&l.id));
    // A ordem leva o ciclo da ocorrência: a Rita lista o ciclo dela, também o de um card antigo.
    ordem["params"]["ciclo"] = json!(Ciclo::da_data(l.vencimento, DiaDeCorte::PADRAO).nome());
    componentes.push(ordem);
    componentes.extend(secao_da_rita(painel));

    if l.estado == EstadoDaLinha::Conciliada {
        componentes.push(json!({
            "type": "action", "id": "nao-paguei", "actionId": "nao-paguei", "label": "Não paguei",
            "style": "danger", "durable": true,
            "confirm": "O banco diz que pagou. Abrir um item em Para resolver?",
            "params": {"ocorrencia": l.id, "revisao": l.revisao},
        }));
    } else if let [so] = l.pagamentos.as_slice()
        && so.desfazivel
    {
        componentes.push(acao_de_desfazer(l, so, "Não paguei"));
    }

    componentes.push(json!({
        "type": "text", "id": ID_DO_RODAPE, "style": "caption",
        "text": format!("lida às {}", hora_minuto(c.agora_ms)),
    }));
    let mut tela = cabecalho(&l.nome, c);
    tela.insert("screenId".into(), json!(id_da_tela_da_linha(l)));
    tela.insert("components".into(), Value::Array(componentes));
    Value::Object(tela)
}

/// O conjunto que a ponte publica de início, para o ensaio sem rede (`sbf hub telas`): os detalhes
/// das saídas do ciclo corrente (até [`MAXIMO_DE_DETALHES`]), a Tela de propostas e os 13 cards
/// (6 antes, o corrente e 6 depois, dentro dos limites), o corrente por último.
///
/// # Errors
/// [`ErroDoPlano`] se o plano não deu para ler.
pub fn telas_da_janela(
    plano: &dyn PlanoDoHub,
    painel: &PainelDaRita,
    hoje: Data,
    c: Carimbo,
) -> Result<Vec<(String, Value)>, ErroDoPlano> {
    let corrente = Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
    let limites = plano.limites_dos_ciclos(hoje)?;
    let mut ciclos: Vec<Ciclo> = (-CICLOS_POR_LADO..=CICLOS_POR_LADO)
        .map(|i| ciclo_a(corrente, i))
        .filter(|x| *x >= limites.primeiro && *x <= limites.ultimo)
        .collect();
    ciclos
        .sort_by_key(|x| std::cmp::Reverse((ordem_do_ciclo(x) - ordem_do_ciclo(&corrente)).abs()));
    let decisoes = plano.decisoes(hoje)?;
    let mut detalhes: Vec<(String, Value)> = Vec::new();
    let mut cards: Vec<(String, Value)> = Vec::new();
    for ciclo in ciclos {
        let v = plano.visao_do_ciclo(ciclo, hoje)?;
        if ciclo == corrente {
            for l in v.com_detalhe().take(MAXIMO_DE_DETALHES) {
                detalhes.push((
                    id_da_tela_da_linha(l),
                    tela_ocorrencia_com(l, painel, hoje, c),
                ));
            }
        }
        let lugar = LugarNoCarrossel {
            home: ciclo == corrente,
            borda: if ciclo == limites.primeiro {
                Some(Borda::Primeira)
            } else if ciclo == limites.ultimo {
                Some(Borda::Ultima)
            } else {
                None
            },
        };
        cards.push((
            id_da_tela_do_ciclo(&ciclo),
            tela_do_ciclo_decidindo(&v, painel, decisoes.perguntas.len(), lugar, hoje, c),
        ));
    }
    let mut out = detalhes;
    out.extend(telas_das_decisoes(&decisoes, c));
    out.push((TELA_PROPOSTAS.to_owned(), tela_propostas(painel, c)));
    out.extend(cards);
    Ok(out)
}

/// Um texto da Rita ou do plano: sempre mascarado e cortado.
pub(crate) fn texto_seguro(t: &str, max: usize) -> String {
    cortar(&mascarar_texto(t), max)
}

pub(crate) fn texto_do_componente(id: &str, texto: &str, estilo: Option<&str>) -> Value {
    let mut c = json!({"type": "text", "id": id, "text": texto});
    if let Some(e) = estilo {
        c["style"] = json!(e);
    }
    c
}

fn secao_das_ordens(painel: &PainelDaRita) -> Option<Value> {
    if painel.ordens.is_empty() {
        return None;
    }
    let itens: Vec<Value> = painel
        .ordens
        .iter()
        .take(MAXIMO_DE_ORDENS)
        .enumerate()
        .map(|(i, o)| {
            let (status, quadro) = match o.situacao {
                SituacaoDaOrdem::Aguardando => ("neutral", "Aguardando a Rita"),
                SituacaoDaOrdem::Respondida => ("ok", "Respondida"),
                SituacaoDaOrdem::Falhou => ("critical", "Não atendida"),
            };
            let sub = if o.mensagem.is_empty() {
                quadro.to_owned()
            } else {
                format!("{quadro}: {}", o.mensagem)
            };
            json!({
                "id": format!("ordem-{i}"),
                "title": texto_seguro(&o.texto, 120),
                "subtitle": texto_seguro(&sub, 200),
                "status": status,
            })
        })
        .collect();
    Some(json!({
        "type": "section", "id": "ordens", "title": "Suas ordens",
        "children": [{"type": "list", "id": "l-ordens", "items": itens}],
    }))
}

fn secao_das_perguntas(painel: &PainelDaRita) -> Option<Value> {
    if painel.perguntas.is_empty() {
        return None;
    }
    let mut filhos: Vec<Value> = Vec::new();
    for (i, q) in painel
        .perguntas
        .iter()
        .take(MAXIMO_DE_PERGUNTAS)
        .enumerate()
    {
        let chave = hash16(&q.id);
        filhos.push(texto_do_componente(
            &format!("q{i}-{chave}"),
            &texto_seguro(&format!("{} (sobre a ordem: {})", q.texto, q.ordem), 400),
            None,
        ));
        for o in q.opcoes.iter().take(8) {
            filhos.push(json!({
                "type": "action",
                "id": format!("e-{}", hash16(&format!("{}|{}", q.id, o.id))),
                "actionId": "escolher",
                "label": texto_seguro(&o.rotulo, 40),
                "style": "secondary",
                "durable": true,
                "params": {"pergunta": q.id, "opcao": o.id},
            }));
        }
    }
    Some(
        json!({"type": "section", "id": "perguntas", "title": "Perguntas da Rita", "children": filhos}),
    )
}

/// O que a Tela diz de um rascunho de padrão: só que foi criado (sem botão de aprovar).
pub const TEXTO_DO_RASCUNHO: &str = "Rascunho de padrão criado; ative na janela";

/// Um item de proposta: o texto, o Aprovar (se não precisa revisar) e o Descartar.
fn itens_da_proposta(p: &PropostaDoHub, filhos: &mut Vec<Value>) {
    let chave = hash16(&p.id);
    let mut texto = texto_seguro(&p.descricao, 300);
    if !p.sugeridos.is_empty() {
        texto.push_str(&format!(
            " · sugerido pela Rita: {}",
            texto_seguro(&p.sugeridos.join(", "), 60)
        ));
    }
    if p.precisa_revisar {
        match &p.estado_atual {
            Some(agora) => texto.push_str(&format!(
                " · precisa revisar: a ocorrência mudou (agora: {})",
                texto_seguro(agora, 120)
            )),
            None => texto.push_str(" · precisa revisar: a ocorrência mudou, peça de novo à Rita"),
        }
    }
    if let Some(o) = &p.ordem {
        texto.push_str(&format!(" · ordem: {}", texto_seguro(o, 80)));
    }
    filhos.push(texto_do_componente(
        &format!("pt-{chave}"),
        &cortar(&texto, 1000),
        None,
    ));
    if !p.precisa_revisar {
        filhos.push(json!({
            "type": "action", "id": format!("ap-{chave}"), "actionId": "aprovar",
            "label": "Aprovar", "style": "primary", "durable": true,
            "params": {"proposta": p.id},
        }));
    }
    filhos.push(json!({
        "type": "action", "id": format!("ds-{chave}"), "actionId": "descartar",
        "label": "Descartar", "style": "secondary", "durable": true,
        "params": {"proposta": p.id},
    }));
}

/// O cabeçalho de um conjunto de conciliações exatas, com UMA action que aprova as que ainda
/// valem (as que a ocorrência mudou ficam de fora e a Tela as marca). `a_aprovar` conta o
/// conjunto inteiro, também o que passou do limite da Tela.
fn cabecalho_das_exatas(ordem: &str, a_aprovar: usize, filhos: &mut Vec<Value>) {
    let chave = hash16(ordem);
    let exatas = plural(a_aprovar, "conciliação exata", "conciliações exatas");
    filhos.push(texto_do_componente(
        &format!("lt-{chave}"),
        &format!("{exatas} da busca para trás (o mesmo ID do Pix): aprove juntas ou uma a uma"),
        Some("caption"),
    ));
    if a_aprovar >= 2 {
        filhos.push(json!({
            "type": "action", "id": format!("al-{chave}"), "actionId": "aprovar-exatas",
            "label": format!("Aprovar as {a_aprovar} exatas"), "style": "primary", "durable": true,
            "confirm": format!("Aprovar as {a_aprovar} conciliações exatas de uma vez?"),
            "params": {"ordem": ordem},
        }));
    }
}

fn secao_das_propostas(painel: &PainelDaRita) -> Option<Value> {
    if painel.propostas.is_empty() {
        return None;
    }
    // Os conjuntos de exatas primeiro (cada um junto), depois as que se aprovam sozinhas.
    let mut conjuntos: Vec<&str> = Vec::new();
    for l in painel
        .propostas
        .iter()
        .filter_map(|p| p.exatas_da_ordem.as_deref())
    {
        if !conjuntos.contains(&l) {
            conjuntos.push(l);
        }
    }
    let mut ordenadas: Vec<&PropostaDoHub> = Vec::new();
    for l in &conjuntos {
        ordenadas.extend(
            painel
                .propostas
                .iter()
                .filter(|p| p.exatas_da_ordem.as_deref() == Some(*l)),
        );
    }
    ordenadas.extend(
        painel
            .propostas
            .iter()
            .filter(|p| p.exatas_da_ordem.is_none()),
    );

    let mut filhos: Vec<Value> = Vec::new();
    let mut conjunto_aberto: Option<&str> = None;
    for p in ordenadas.iter().take(MAXIMO_DE_PROPOSTAS) {
        if p.exatas_da_ordem.as_deref() != conjunto_aberto {
            conjunto_aberto = p.exatas_da_ordem.as_deref();
            if let Some(l) = conjunto_aberto {
                let a_aprovar = painel
                    .propostas
                    .iter()
                    .filter(|x| x.exatas_da_ordem.as_deref() == Some(l) && !x.precisa_revisar)
                    .count();
                cabecalho_das_exatas(l, a_aprovar, &mut filhos);
            }
        }
        itens_da_proposta(p, &mut filhos);
    }
    if painel.propostas.len() > MAXIMO_DE_PROPOSTAS {
        filhos.push(texto_do_componente(
            "mais-propostas",
            &format!(
                "mais {} depois de decidir estas",
                painel.propostas.len() - MAXIMO_DE_PROPOSTAS
            ),
            Some("caption"),
        ));
    }
    Some(json!({"type": "section", "id": "propostas", "title": "Propostas", "children": filhos}))
}

/// Os rascunhos de padrão: só texto, nunca um botão de aprovar (quem ativa é o usuário, na
/// janela).
fn secao_dos_rascunhos(painel: &PainelDaRita) -> Option<Value> {
    if painel.rascunhos.is_empty() {
        return None;
    }
    let filhos: Vec<Value> = painel
        .rascunhos
        .iter()
        .take(MAXIMO_DE_RASCUNHOS)
        .enumerate()
        .map(|(i, r)| {
            texto_do_componente(
                &format!("rp-{i}"),
                &cortar(
                    &format!(
                        "{TEXTO_DO_RASCUNHO} · ordem: {}",
                        texto_seguro(&r.ordem, 80)
                    ),
                    300,
                ),
                None,
            )
        })
        .collect();
    Some(json!({
        "type": "section", "id": "rascunhos", "title": "Rascunhos de padrão", "children": filhos,
    }))
}

fn secao_das_aplicadas(painel: &PainelDaRita) -> Option<Value> {
    if painel.aplicadas.is_empty() {
        return None;
    }
    let mut filhos: Vec<Value> = Vec::new();
    for a in painel.aplicadas.iter().take(MAXIMO_DE_APLICADAS) {
        let chave = hash16(&a.alteracao);
        filhos.push(texto_do_componente(
            &format!("at-{chave}"),
            &texto_seguro(&a.descricao, 300),
            None,
        ));
        filhos.push(json!({
            "type": "action", "id": format!("dr-{chave}"), "actionId": "desfazer-rita",
            "label": "Desfazer", "style": "danger", "durable": true,
            "confirm": texto_seguro(&format!("Desfazer: {}?", a.descricao), 200),
            "params": {"alteracao": a.alteracao},
        }));
    }
    Some(json!({
        "type": "section", "id": "aplicadas", "title": "Aplicadas pela Rita", "children": filhos,
    }))
}

/// A Tela de propostas, `propostas`: as ordens recentes (o que a Rita entendeu ou por que não
/// atendeu), as perguntas, as propostas (até 12 abertas) e as últimas 10 alterações da Rita.
/// Todo texto que vem da Rita ou do plano passa pela máscara.
#[must_use]
pub fn tela_propostas(painel: &PainelDaRita, c: Carimbo) -> Value {
    let mut componentes: Vec<Value> = Vec::new();
    let secoes = [
        secao_das_ordens(painel),
        secao_das_perguntas(painel),
        secao_das_propostas(painel),
        secao_dos_rascunhos(painel),
        secao_das_aplicadas(painel),
    ];
    let vazia = secoes.iter().all(Option::is_none);
    componentes.extend(secoes.into_iter().flatten());
    if vazia {
        componentes.push(texto_do_componente("vazio", "Nada pendente da Rita.", None));
    }
    componentes.push(json!({
        "type": "text", "id": ID_DO_RODAPE, "style": "caption",
        "text": format!("lida às {}", hora_minuto(c.agora_ms)),
    }));
    let mut tela = cabecalho("Propostas da Rita", c);
    tela.insert("screenId".into(), json!(TELA_PROPOSTAS));
    tela.insert("components".into(), Value::Array(componentes));
    Value::Object(tela)
}

/// A chave do conteúdo de uma Tela: o hash do JSON sem `version`, `generatedAt` e o rodapé. Duas
/// Telas com a mesma chave dizem o mesmo; só a hora de leitura as separa.
#[must_use]
pub fn chave_de_conteudo(tela: &Value) -> String {
    let mut t = tela.clone();
    if let Some(o) = t.as_object_mut() {
        o.remove("version");
        o.remove("generatedAt");
        if let Some(Value::Array(cs)) = o.get_mut("components") {
            cs.retain(|c| c.get("id").and_then(Value::as_str) != Some(ID_DO_RODAPE));
        }
    }
    let texto = serde_json::to_string(&t).unwrap_or_default();
    Sha256::digest(texto.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::falso::{linha_de_teste, pausada_de_teste};

    fn d(t: &str) -> Data {
        Data::de_iso(t).expect("data")
    }

    const C: Carimbo = Carimbo {
        versao: 1_000,
        // 2026-12-01T15:30:00Z = 12:30 em São Paulo.
        agora_ms: 1_796_139_000_000,
    };

    fn ciclo_de(t: &str) -> Ciclo {
        Ciclo::da_data(d(t), DiaDeCorte::PADRAO)
    }

    /// A visão do ciclo de 2026-12-01 (20/11 a 19/12) com estas saídas.
    fn visao(linhas: Vec<LinhaDoHub>) -> VisaoDoCiclo {
        VisaoDoCiclo {
            ciclo: ciclo_de("2026-12-01"),
            linhas,
            outras: vec![],
            pausadas: vec![],
            entradas: EntradasDoHub::default(),
        }
    }

    /// Todas as Telas que a ponte publicaria para este ciclo (os detalhes de cada saída, a de
    /// propostas e o card por último), para os testes de privacidade e de forma.
    fn todas_as_telas(v: &VisaoDoCiclo, painel: &PainelDaRita, hoje: Data) -> Vec<(String, Value)> {
        let mut out: Vec<(String, Value)> = v
            .linhas
            .iter()
            .map(|l| {
                (
                    id_da_tela_da_linha(l),
                    tela_ocorrencia_com(l, painel, hoje, C),
                )
            })
            .collect();
        out.push((TELA_PROPOSTAS.to_owned(), tela_propostas(painel, C)));
        out.push((
            id_da_tela_do_ciclo(&v.ciclo),
            tela_do_ciclo_com(v, painel, LugarNoCarrossel::default(), hoje, C),
        ));
        out
    }

    fn card(v: &VisaoDoCiclo, hoje: Data) -> Value {
        tela_do_ciclo(v, LugarNoCarrossel::default(), hoje, C)
    }

    fn no_grupo(mut l: LinhaDoHub, grupo: &str, subgrupo: Option<&str>) -> LinhaDoHub {
        l.grupo = grupo.to_owned();
        l.subgrupo = subgrupo.map(str::to_owned);
        l
    }

    fn paga_de_teste(id: &str, nome: &str, dia: &str, valor: i64) -> LinhaDoHub {
        let mut l = linha_de_teste(id, nome, d(dia), valor);
        l.informado = valor;
        l.falta = 0;
        l.a_conferir = valor;
        l.estado = EstadoDaLinha::PagoInformado;
        l
    }

    fn texto_de(tela: &Value, id: &str) -> Option<String> {
        fn achar(cs: &[Value], id: &str) -> Option<String> {
            for c in cs {
                if c["id"] == id {
                    return c["text"].as_str().map(str::to_owned);
                }
                if let Some(f) = c["children"].as_array()
                    && let Some(t) = achar(f, id)
                {
                    return Some(t);
                }
            }
            None
        }
        achar(tela["components"].as_array()?, id)
    }

    /// O `screenId` do detalhe de uma ocorrência do ciclo 2026-11 (as de teste vencem em dezembro).
    fn det(id: &str) -> String {
        id_da_tela_da_ocorrencia(&Ciclo::do_mes(2026, 11, DiaDeCorte::PADRAO), id)
    }

    fn secao<'a>(tela: &'a Value, id: &str) -> Option<&'a Value> {
        tela["components"]
            .as_array()?
            .iter()
            .find(|c| c["type"] == "section" && c["id"] == id)
    }

    /// A seção filha (de qualquer profundidade) com este id.
    fn secao_filha<'a>(pai: &'a Value, id: &str) -> Option<&'a Value> {
        for f in pai["children"].as_array()? {
            if f["type"] == "section" {
                if f["id"] == id {
                    return Some(f);
                }
                if let Some(x) = secao_filha(f, id) {
                    return Some(x);
                }
            }
        }
        None
    }

    /// A fundura de seções: uma seção sozinha vale 1, uma dentro de outra vale 2.
    fn fundura_de_secoes(c: &Value) -> usize {
        let filhas = c["children"].as_array().map_or(0, |f| {
            f.iter()
                .filter(|x| x["type"] == "section")
                .map(fundura_de_secoes)
                .max()
                .unwrap_or(0)
        });
        usize::from(c["type"] == "section") + filhas
    }

    /// Falha se alguma seção da Tela tem seção dentro de seção dentro de seção.
    fn assert_sem_tres_niveis(tela: &Value) {
        for c in tela["components"].as_array().unwrap() {
            assert!(
                fundura_de_secoes(c) <= 2,
                "seção dentro de seção dentro de seção: {}",
                c["id"]
            );
        }
    }

    fn secao_do_grupo_de<'a>(tela: &'a Value, nome: &str) -> &'a Value {
        tela["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["type"] == "section" && g["title"] == nome)
            .unwrap_or_else(|| panic!("grupo {nome}"))
    }

    #[test]
    fn card_titulo_total_apoio_entradas_ordem_e_grupo_do_carrossel() {
        let hoje = d("2026-12-01");
        let mut atrasada = linha_de_teste("a1", "Luz", d("2026-11-25"), 12_000);
        atrasada.estado = EstadoDaLinha::EmAtraso;
        let vence_hoje = linha_de_teste("h1", "Internet", hoje, 8_000);
        let proxima = linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100_000);
        let mut v = visao(vec![atrasada, vence_hoje, proxima]);
        v.entradas = EntradasDoHub {
            salario_previsto: 500_000,
            salario_recebido: 500_000,
            outras_previsto: 30_000,
            outras_recebido: 0,
        };
        let tela = tela_do_ciclo(
            &v,
            LugarNoCarrossel {
                home: true,
                borda: None,
            },
            hoje,
            C,
        );

        assert_eq!(tela["screenId"], "ciclo-2026-11");
        assert_eq!(tela["version"], 1_000);
        assert_eq!(
            texto_de(&tela, "titulo").unwrap(),
            "Ciclo 2026-11 · 20/11 a 19/12"
        );
        let total = &tela["components"][1];
        assert_eq!(total["label"], "Falta pagar");
        assert_eq!(total["unit"], "R$");
        assert_eq!(total["band"], "critical");
        assert_eq!(total["value"], 1_200.0);
        assert_eq!(total["max"], 1_200.0);
        assert_eq!(
            texto_de(&tela, "apoio").unwrap(),
            "R$ 120,00 em atraso · R$ 80,00 vencem hoje · R$ 0,00 informados, a conferir"
        );
        assert_eq!(
            texto_de(&tela, "entradas").unwrap(),
            "Entradas: Salário recebido R$ 5.000,00 · outras a receber R$ 300,00"
        );
        assert_eq!(texto_de(&tela, ID_DO_RODAPE).unwrap(), "lida às 12:30");
        // O campo de ordem leva o ciclo do card (a Rita o recebe como contexto).
        let ordem = &tela["components"][4];
        assert_eq!(ordem["type"], "search");
        assert_eq!(ordem["actionId"], "ordem");
        assert_eq!(ordem["placeholder"], "Diga o que pagou ou pergunte");
        assert_eq!(ordem["dictation"], true);
        assert_eq!(ordem["durable"], true);
        assert_eq!(ordem["params"], json!({"ciclo": "2026-11"}));
        // O lugar no carrossel: order = ano * 12 + (mês - 1) do início do ciclo, home só aqui.
        assert_eq!(
            tela["group"],
            json!({
                "id": "ciclos", "label": "Ciclos", "icon": "bolso",
                "order": 2026 * 12 + 10, "home": true,
                "extend": {"actionId": "carregar-ciclos"},
            })
        );
    }

    #[test]
    fn so_o_corrente_e_home_e_as_pontas_levam_edge() {
        let hoje = d("2026-12-01");
        let v = visao(vec![]);
        let g = |lugar| tela_do_ciclo(&v, lugar, hoje, C)["group"].clone();
        let meio = g(LugarNoCarrossel::default());
        assert!(meio.get("home").is_none() && meio.get("edge").is_none());
        let primeira = g(LugarNoCarrossel {
            home: false,
            borda: Some(Borda::Primeira),
        });
        assert_eq!(primeira["edge"], "first");
        let ultima = g(LugarNoCarrossel {
            home: false,
            borda: Some(Borda::Ultima),
        });
        assert_eq!(ultima["edge"], "last");
        // O `order` anda um por ciclo, também na virada do ano.
        let dez = Ciclo::do_mes(2026, 12, DiaDeCorte::PADRAO);
        let jan = dez.seguinte();
        assert_eq!(ordem_do_ciclo(&jan), ordem_do_ciclo(&dez) + 1);
        assert_eq!(ciclo_da_ordem(ordem_do_ciclo(&jan)), Some(jan));
        assert_eq!(ciclo_da_tela("ciclo-2027-01"), Some(jan));
        assert_eq!(ciclo_da_tela("ciclo-2027-1"), None);
        assert_eq!(ciclo_da_tela("ocorrencia-x"), None);
        assert_eq!(ciclo_do_nome("2027-01"), Some(jan));
        assert_eq!(ciclo_do_nome("2027-13"), None);
    }

    #[test]
    fn o_ensaio_traz_13_cards_o_corrente_por_ultimo_e_so_os_detalhes_dele() {
        use crate::falso::PlanoFalso;
        let plano = PlanoFalso::novo(
            d("2026-12-01"),
            vec![
                linha_de_teste("a1", "Aluguel", d("2026-12-10"), 100_000),
                linha_de_teste("v1", "Antiga", d("2026-09-10"), 5_000),
            ],
        );
        let telas = telas_da_janela(&plano, &PainelDaRita::default(), d("2026-12-01"), C).unwrap();
        let ids: Vec<&str> = telas.iter().map(|(i, _)| i.as_str()).collect();
        assert_eq!(ids[0], det("a1"));
        assert_eq!(ids[1], "propostas");
        assert_eq!(ids.len(), 1 + 1 + 13);
        assert_eq!(*ids.last().unwrap(), "ciclo-2026-11");
        assert!(
            !ids.contains(&det("v1").as_str()),
            "detalhe de ciclo antigo é sob demanda"
        );
        assert!(ids.contains(&"ciclo-2026-08"), "a Antiga mora no card dela");
    }

    #[test]
    fn entradas_com_texto_para_cada_situacao() {
        let t = |e: EntradasDoHub| texto_das_entradas(&e);
        assert_eq!(
            t(EntradasDoHub::default()),
            "Entradas: nada previsto neste ciclo"
        );
        assert_eq!(
            t(EntradasDoHub {
                salario_previsto: 500_000,
                salario_recebido: 200_000,
                ..EntradasDoHub::default()
            }),
            "Entradas: Salário recebido R$ 2.000,00 de R$ 5.000,00"
        );
        assert_eq!(
            t(EntradasDoHub {
                outras_previsto: 0,
                outras_recebido: 5_000,
                ..EntradasDoHub::default()
            }),
            "Entradas: outras recebido R$ 50,00"
        );
    }

    #[test]
    fn band_attention_so_com_vencimento_hoje_e_ok_sem_nada() {
        let hoje = d("2026-12-01");
        let v = visao(vec![linha_de_teste("h1", "Internet", hoje, 8_000)]);
        assert_eq!(card(&v, hoje)["components"][1]["band"], "attention");
        let v = visao(vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)]);
        assert_eq!(card(&v, hoje)["components"][1]["band"], "ok");
    }

    #[test]
    fn as_saidas_vem_por_grupo_na_ordem_do_usuario_com_o_pago_recolhido() {
        let hoje = d("2026-12-01");
        let mut atraso = linha_de_teste("a1", "Luz", d("2026-11-25"), 12_000);
        atraso.estado = EstadoDaLinha::EmAtraso;
        let v = visao(vec![
            no_grupo(atraso, "Essencial", None),
            no_grupo(
                linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100_000),
                "Essencial",
                None,
            ),
            no_grupo(
                paga_de_teste("g1", "Gás", "2026-11-28", 9_000),
                "Essencial",
                None,
            ),
            no_grupo(
                paga_de_teste("n1", "Streaming", "2026-12-02", 4_000),
                "Lazer",
                Some("Telas"),
            ),
            no_grupo(
                linha_de_teste("n2", "Jogos", d("2026-12-15"), 3_000),
                "Parcial",
                None,
            ),
        ]);
        let tela = card(&v, hoje);
        // "Saídas" é um título; os grupos vêm logo abaixo, como seções de topo, na ordem do usuário.
        let comps = tela["components"].as_array().unwrap();
        let pos = comps.iter().position(|c| c["id"] == "saidas").unwrap();
        assert_eq!(comps[pos]["type"], "text");
        assert_eq!(comps[pos]["text"], "Saídas");
        let titulos: Vec<&str> = comps[pos + 1..]
            .iter()
            .take_while(|c| c["type"] == "section" && c["id"].as_str().unwrap().starts_with("g-"))
            .map(|g| g["title"].as_str().unwrap())
            .collect();
        assert_eq!(
            titulos,
            ["Essencial", "Lazer", "Parcial"],
            "a ordem do usuário"
        );

        // Com algo em aberto: expandido, a lista do que falta, o checklist e as pagas recolhidas.
        let essencial = secao_do_grupo_de(&tela, "Essencial");
        assert_eq!(essencial["collapsed"], false);
        assert_eq!(essencial["summary"], "falta R$ 1.120,00 · 2 em aberto");
        let tipos: Vec<&str> = essencial["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["type"].as_str().unwrap())
            .collect();
        assert_eq!(tipos, ["list", "checklist", "section"]);
        let lista = &essencial["children"][0];
        let item = &lista["items"][0];
        assert_eq!(item["id"], "a1");
        assert_eq!(item["screenId"], det("a1"));
        assert_eq!(item["status"], "critical");
        assert_eq!(item["trailing"], "R$ 120,00");
        assert_eq!(
            item["subtitle"],
            "vence 25/11 · previsto R$ 120,00 · falta R$ 120,00"
        );
        assert_eq!(lista["items"][1]["status"], "neutral");
        let pagas = &essencial["children"][2];
        assert_eq!(pagas["collapsed"], true);
        assert_eq!(pagas["summary"], "1 pagas · R$ 90,00");
        let paga = &pagas["children"][0]["items"][0];
        assert_eq!(paga["status"], "ok");
        assert_eq!(
            paga["subtitle"],
            "vence 28/11 · previsto R$ 90,00 · pago · a conferir"
        );

        // Sem nada em aberto: o grupo vem recolhido e diz "tudo pago".
        let lazer = secao_do_grupo_de(&tela, "Lazer");
        assert_eq!(lazer["collapsed"], true);
        assert_eq!(lazer["summary"], "tudo pago · R$ 40,00");
        assert!(secao_filha(lazer, &format!("p-{}", hash16("Lazer"))).is_some());
        assert!(
            !lazer["children"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["type"] == "checklist"),
            "sem nada em aberto não há o que marcar"
        );
        // Só as saídas deste ciclo entram no total: 120 + 1.000 + 30.
        assert_eq!(tela["components"][1]["value"], 1_150.0);
    }

    #[test]
    fn o_subgrupo_vira_titulo_de_lista_dentro_da_secao_do_grupo() {
        let hoje = d("2026-12-01");
        let v = visao(vec![
            no_grupo(
                linha_de_teste("a", "Aluguel", d("2026-12-10"), 100_000),
                "Lar",
                None,
            ),
            no_grupo(
                linha_de_teste("b", "Streaming", d("2026-12-11"), 4_000),
                "Lar",
                Some("Telas"),
            ),
            no_grupo(
                linha_de_teste("c", "Internet", d("2026-12-12"), 9_000),
                "Lar",
                Some("Telas"),
            ),
        ]);
        let tela = card(&v, hoje);
        let lar = secao_do_grupo_de(&tela, "Lar");
        let listas: Vec<&Value> = lar["children"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["type"] == "list")
            .collect();
        assert_eq!(listas.len(), 2);
        assert!(listas[0].get("title").is_none(), "sem subgrupo, sem título");
        assert_eq!(listas[1]["title"], "Telas");
        assert_eq!(listas[1]["items"].as_array().unwrap().len(), 2);
        // Nunca um terceiro nível de seção (o contrato 0.8 aceita um só dentro de outra).
        assert_sem_tres_niveis(&tela);
    }

    #[test]
    fn o_checklist_marca_so_o_que_esta_em_aberto_com_ids_curtos_e_no_maximo_12() {
        let hoje = d("2026-12-01");
        let mut linhas: Vec<LinhaDoHub> = (0..30)
            .map(|i| {
                linha_de_teste(
                    &format!("recorrente-bem-longo-{i}:2026-12"),
                    "Conta",
                    d("2026-12-10"),
                    100 + i,
                )
            })
            .collect();
        linhas.push(paga_de_teste("paga:2026-12", "Paga", "2026-12-02", 500));
        let tela = card(&visao(linhas.clone()), hoje);
        let essencial = secao_do_grupo_de(&tela, "Essencial");
        let checklists: Vec<&Value> = essencial["children"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["type"] == "checklist")
            .collect();
        assert_eq!(checklists.len(), 3, "30 em aberto: 12 + 12 + 6");
        let tamanhos: Vec<usize> = checklists
            .iter()
            .map(|c| c["groups"][0]["items"].as_array().unwrap().len())
            .collect();
        assert_eq!(tamanhos, [12, 12, 6]);
        let ids_dos_checklists: Vec<&str> = checklists
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids_dos_checklists
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            3
        );
        let c = checklists[0];
        assert_eq!(c["actionId"], "paguei-marcados");
        assert_eq!(c["label"], "Paguei os marcados");
        assert_eq!(c["groups"][0]["title"], "Essencial");
        let mut todos_os_ids = std::collections::HashSet::new();
        for ck in &checklists {
            for item in ck["groups"][0]["items"].as_array().unwrap() {
                let id = item["id"].as_str().unwrap();
                assert_eq!(id.len(), 14, "8 do id + 6 da revisão");
                assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
                assert_eq!(item["checked"], false, "nada vem marcado");
                todos_os_ids.insert(id.to_owned());
            }
        }
        assert_eq!(todos_os_ids.len(), 30, "a paga não entra no checklist");
        // O param `approve` de um checklist de 12 cabe nos 200 caracteres da ação.
        let aprovados = checklists[0]
            .get("groups")
            .and_then(|g| g[0]["items"].as_array())
            .map(|itens| {
                itens
                    .iter()
                    .filter_map(|i| i["id"].as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap();
        assert!(aprovados.len() <= 200, "{}", aprovados.len());
        // O item volta com o prefixo do id e a revisão que a Tela mostrava.
        let l = &linhas[0];
        let item = id_do_item_marcavel(&l.id, &l.revisao);
        assert_eq!(&item[..8], prefixo_da_ocorrencia(&l.id));
        assert_eq!(revisao_do_item(&item), &l.revisao[..6]);
    }

    #[test]
    fn descontos_passagem_e_fatura_ficam_em_secoes_recolhidas_sem_toque() {
        let hoje = d("2026-12-01");
        let mut v = visao(vec![linha_de_teste(
            "p1",
            "Aluguel",
            d("2026-12-10"),
            100_000,
        )]);
        let mut inss = linha_de_teste("d1", "INSS", d("2026-11-25"), 50_000);
        inss.natureza = NaturezaDaLinha::DescontoEmFolha;
        let mut bolao = linha_de_teste("b1", "Bolão", d("2026-12-05"), 2_000);
        bolao.natureza = NaturezaDaLinha::Passagem;
        v.outras = vec![inss, bolao];
        let tela = card(&v, hoje);
        let descontos = secao(&tela, "descontos").unwrap();
        assert_eq!(descontos["title"], "Descontos em folha");
        assert_eq!(descontos["collapsed"], true);
        assert_eq!(descontos["summary"], "1 · R$ 500,00");
        assert!(
            descontos["children"][0]["items"][0]
                .get("screenId")
                .is_none()
        );
        assert!(secao(&tela, "passagem").is_some());
        assert!(secao(&tela, "fatura").is_none(), "só se houver");
        // Não entram no que falta pagar.
        assert_eq!(tela["components"][1]["value"], 1_000.0);
    }

    #[test]
    fn nenhuma_tela_tem_secao_dentro_de_secao_dentro_de_secao() {
        let hoje = d("2026-12-01");
        let mut inss = linha_de_teste("d1", "INSS", d("2026-11-25"), 50_000);
        inss.natureza = NaturezaDaLinha::DescontoEmFolha;
        let mut v = visao(vec![
            no_grupo(
                linha_de_teste("a1", "Luz", d("2026-12-10"), 12_000),
                "Essencial",
                None,
            ),
            no_grupo(
                paga_de_teste("g1", "Gás", "2026-11-28", 9_000),
                "Essencial",
                Some("Casa"),
            ),
            no_grupo(
                paga_de_teste("n1", "Streaming", "2026-12-02", 4_000),
                "Lazer",
                None,
            ),
        ]);
        v.outras = vec![inss];
        let tela = card(&v, hoje);
        assert_sem_tres_niveis(&tela);
        // O mesmo, com a Rita no card e nos detalhes.
        let c = Carimbo {
            versao: 1,
            agora_ms: 1,
        };
        let com_rita = tela_do_ciclo_com(
            &v,
            &PainelDaRita::default(),
            LugarNoCarrossel::default(),
            hoje,
            c,
        );
        assert_sem_tres_niveis(&com_rita);
        for l in &v.linhas {
            assert_sem_tres_niveis(&tela_ocorrencia(l, hoje, c));
        }
        // Prova de que o teste pega o terceiro nível.
        let mut torta = tela.clone();
        let g = torta["components"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["id"].as_str().is_some_and(|i| i.starts_with("g-")))
            .unwrap();
        let pagas = g["children"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|c| c["type"] == "section")
            .unwrap();
        pagas["children"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "section", "id": "x", "children": []}));
        assert!(std::panic::catch_unwind(|| assert_sem_tres_niveis(&torta)).is_err());
    }

    #[test]
    fn ocorrencias_homonimas_ficam_separadas_pelo_id() {
        let hoje = d("2026-12-01");
        let v = visao(vec![
            linha_de_teste("oc-1", "Diarista", d("2026-12-04"), 15_000),
            linha_de_teste("oc-2", "Diarista", d("2026-12-11"), 15_000),
        ]);
        let tela = card(&v, hoje);
        let itens = secao_do_grupo_de(&tela, "Essencial")["children"][0]["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(itens.len(), 2);
        assert_eq!(itens[0]["screenId"], det("oc-1"));
        assert_eq!(itens[1]["screenId"], det("oc-2"));
        assert_ne!(itens[0]["subtitle"], itens[1]["subtitle"]);
    }

    #[test]
    fn ciclo_sem_saidas_diz_que_nao_ha_o_que_pagar() {
        let tela = card(&visao(vec![]), d("2026-12-01"));
        assert_eq!(
            texto_de(&tela, "vazio").unwrap(),
            "Nenhuma saída prevista neste ciclo"
        );
        assert_eq!(tela["components"][1]["value"], 0.0);
        assert_eq!(tela["components"][1]["band"], "ok");
        assert!(tela["components"][1].get("max").is_none());
    }

    #[test]
    fn valor_sem_confirmacao_marca_estimativa() {
        let mut l = linha_de_teste("e1", "Cartão", d("2026-12-15"), 0);
        l.previsto = None;
        l.sem_valor_confirmado = true;
        l.falta = 0;
        let tela = card(&visao(vec![l]), d("2026-12-01"));
        assert_eq!(tela["components"][1]["label"], "Falta pagar (estimativa)");
        let item = &secao_do_grupo_de(&tela, "Essencial")["children"][0]["items"][0];
        assert!(
            item["subtitle"]
                .as_str()
                .unwrap()
                .contains("sem valor definido")
        );
        // Sem valor não entra no checklist, mas o detalhe segue acessível pela lista.
        assert!(item.get("screenId").is_some());
        let grupo = secao_do_grupo_de(&tela, "Essencial");
        assert!(
            grupo["children"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["type"] != "checklist"),
            "sem checklist quando só há linha sem valor"
        );
    }

    #[test]
    fn a_linha_sem_valor_fica_fora_do_checklist_e_as_demais_continuam_nele() {
        let mut sem = linha_de_teste("e1", "Cartão", d("2026-12-15"), 0);
        sem.previsto = None;
        sem.sem_valor_confirmado = true;
        sem.falta = 0;
        let com = linha_de_teste("e2", "Luz", d("2026-12-10"), 12_000);
        let tela = card(&visao(vec![sem, com]), d("2026-12-01"));
        let grupo = secao_do_grupo_de(&tela, "Essencial");
        let checklist = grupo["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["type"] == "checklist")
            .unwrap();
        let itens = checklist["groups"][0]["items"].as_array().unwrap();
        assert_eq!(itens.len(), 1);
        assert_eq!(itens[0]["title"], "Luz");
    }

    #[test]
    fn so_a_ocorrencia_em_aberto_sem_valor_confirmado_torna_o_total_estimativa() {
        // Paga (falta 0, informado cobre o previsto): o valor incerto dela não mexe no total.
        let mut paga = linha_de_teste("p1", "Água", d("2026-12-05"), 8_000);
        paga.sem_valor_confirmado = true;
        paga.informado = 8_000;
        paga.falta = 0;
        paga.estado = EstadoDaLinha::PagoInformado;
        let aberta = linha_de_teste("a1", "Aluguel", d("2026-12-10"), 100_000);
        let tela = card(&visao(vec![paga.clone(), aberta]), d("2026-12-01"));
        assert_eq!(tela["components"][1]["label"], "Falta pagar");
        // Em aberto (falta > 0) e só estimada: o total é estimativa.
        let mut estimada = linha_de_teste("e1", "Luz", d("2026-12-12"), 20_000);
        estimada.sem_valor_confirmado = true;
        let tela = card(&visao(vec![paga, estimada]), d("2026-12-01"));
        assert_eq!(tela["components"][1]["label"], "Falta pagar (estimativa)");
    }

    #[test]
    fn lista_passando_de_cem_vira_mais_n() {
        let linhas: Vec<LinhaDoHub> = (0..130)
            .map(|i| linha_de_teste(&format!("o{i}"), "Conta", d("2026-12-10"), 100))
            .collect();
        let tela = card(&visao(linhas), d("2026-12-01"));
        let itens = secao_do_grupo_de(&tela, "Essencial")["children"][0]["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(itens.len(), 100);
        assert_eq!(itens[99]["title"], "mais 31");
        assert!(
            texto_de(&tela, ID_DO_RODAPE)
                .unwrap()
                .contains("mais 31 na janela")
        );
    }

    #[test]
    fn o_paguei_sugere_previsto_menos_informado_e_nao_a_falta_com_conciliado_parcial() {
        let mut l = linha_de_teste("oc9", "Aluguel", d("2026-12-04"), 100_000);
        l.conciliado = 30_000;
        l.falta = 70_000;
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let f = componentes_de(&tela, "form")[0].clone();
        assert_eq!(f["fields"][0]["initial"].as_i64(), Some(100_000));
        assert_eq!(valor_a_informar(&l), 100_000);
        l.informado = 100_000;
        l.falta = 0;
        assert_eq!(valor_a_informar(&l), 0);
    }

    fn com_pagamento(mut l: LinhaDoHub, id: &str, valor: i64, data: &str) -> LinhaDoHub {
        l.pagamentos.push(PagamentoDoHub {
            id: id.to_owned(),
            valor,
            data: d(data),
            origem: "manual".to_owned(),
            desfazivel: true,
        });
        l.informado += valor;
        l.falta = (l.previsto.unwrap_or(0) - l.informado).max(0);
        l.estado = EstadoDaLinha::Parcial;
        l.revisao = "rev2".to_owned();
        l
    }

    fn componentes_de<'a>(tela: &'a Value, tipo: &str) -> Vec<&'a Value> {
        fn colher<'a>(cs: &'a [Value], tipo: &str, out: &mut Vec<&'a Value>) {
            for c in cs {
                if c["type"] == tipo {
                    out.push(c);
                }
                if let Some(f) = c["children"].as_array() {
                    colher(f, tipo, out);
                }
            }
        }
        let mut out = Vec::new();
        colher(tela["components"].as_array().unwrap(), tipo, &mut out);
        out
    }

    #[test]
    fn detalhe_traz_o_formulario_paguei_com_valor_e_data_sugeridos() {
        let hoje = d("2026-12-01");
        let l = com_pagamento(
            linha_de_teste("oc9", "Diarista", d("2026-12-04"), 60_000),
            "pg1",
            15_000,
            "2026-11-27",
        );
        let tela = tela_ocorrencia(&l, hoje, C);
        assert_eq!(tela["screenId"], det("oc9"));
        assert_eq!(tela["title"], "Diarista");
        let forms = componentes_de(&tela, "form");
        assert_eq!(
            forms.len(),
            1,
            "com pagamento só o Paguei: o Pausar não vale"
        );
        let f = forms[0];
        assert_eq!(f["actionId"], "paguei");
        assert_eq!(f["durable"], true);
        assert_eq!(f["params"], json!({"ocorrencia": "oc9", "revisao": "rev2"}));
        let valor = &f["fields"][0];
        assert_eq!(
            (
                valor["kind"].as_str(),
                valor["initial"].as_i64(),
                valor["min"].as_i64()
            ),
            (Some("money"), Some(45_000), Some(1))
        );
        let data = &f["fields"][1];
        assert_eq!(data["kind"], "date");
        assert_eq!(data["initial"], "2026-12-01");
        assert_eq!(data["max"], "2026-12-01");
        // Nome do campo nunca colide com param fixo.
        for campo in f["fields"].as_array().unwrap() {
            assert!(f["params"].get(campo["name"].as_str().unwrap()).is_none());
        }
    }

    #[test]
    fn a_data_sugerida_do_paguei_e_o_vencimento_se_o_ciclo_passou_e_hoje_no_corrente() {
        let hoje = d("2026-12-01");
        // Ciclo 2026-09 (20/09 a 19/10): já passou; vence 05/10.
        let antiga = linha_de_teste("o1", "Diarista", d("2026-10-05"), 60_000);
        let tela = tela_ocorrencia(&antiga, hoje, C);
        let f = componentes_de(&tela, "form")[0].clone();
        assert_eq!(f["fields"][1]["initial"], "2026-10-05");
        assert_eq!(
            f["fields"][1]["max"], "2026-12-01",
            "o máximo é sempre hoje"
        );
        // Ciclo corrente, vencimento depois de hoje: hoje (nunca futura).
        let corrente = linha_de_teste("o2", "Aluguel", d("2026-12-10"), 100_000);
        let f = componentes_de(&tela_ocorrencia(&corrente, hoje, C), "form")[0].clone();
        assert_eq!(f["fields"][1]["initial"], "2026-12-01");
        // Ciclo corrente com vencimento já passado dentro dele: também hoje.
        let atrasada = linha_de_teste("o3", "Luz", d("2026-11-25"), 12_000);
        let f = componentes_de(&tela_ocorrencia(&atrasada, hoje, C), "form")[0].clone();
        assert_eq!(f["fields"][1]["initial"], "2026-12-01");
        assert_eq!(data_sugerida(&antiga, hoje), d("2026-10-05"));
    }

    #[test]
    fn nao_paguei_com_um_pagamento_e_so_confirmar() {
        let l = com_pagamento(
            linha_de_teste("oc9", "Luz", d("2026-12-04"), 10_000),
            "pg1",
            4_000,
            "2026-11-27",
        );
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let acoes = componentes_de(&tela, "action");
        assert_eq!(acoes.len(), 1);
        assert_eq!(acoes[0]["label"], "Não paguei");
        assert_eq!(acoes[0]["actionId"], "desfazer");
        assert_eq!(acoes[0]["durable"], true);
        assert_eq!(
            acoes[0]["params"],
            json!({"ocorrencia": "oc9", "revisao": "rev2", "pagamento": "pg1"})
        );
        assert!(acoes[0]["confirm"].as_str().unwrap().contains("R$ 40,00"));
    }

    #[test]
    fn com_varios_pagamentos_cada_item_tem_o_seu_desfazer() {
        let mut l = com_pagamento(
            linha_de_teste("oc9", "Diarista", d("2026-12-04"), 60_000),
            "pg1",
            15_000,
            "2026-11-27",
        );
        l = com_pagamento(l, "pg2", 15_000, "2026-12-01");
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let acoes = componentes_de(&tela, "action");
        assert_eq!(acoes.len(), 2);
        assert_eq!(acoes[0]["params"]["pagamento"], "pg1");
        assert_eq!(acoes[1]["params"]["pagamento"], "pg2");
        assert!(acoes.iter().all(|a| a["label"] != "Não paguei"));
        assert_eq!(
            componentes_de(&tela, "list")[0]["items"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn sem_pagamento_nao_ha_nao_paguei() {
        let tela = tela_ocorrencia(
            &linha_de_teste("oc9", "Luz", d("2026-12-04"), 10_000),
            d("2026-12-01"),
            C,
        );
        assert!(componentes_de(&tela, "action").is_empty());
        assert_eq!(
            componentes_de(&tela, "form").len(),
            2,
            "o Paguei e o Pausar"
        );
    }

    #[test]
    fn conciliada_oferece_nao_paguei_que_o_plano_recusa() {
        let mut l = linha_de_teste("oc9", "Luz", d("2026-11-28"), 10_000);
        l.conciliado = 10_000;
        l.informado = 10_000;
        l.falta = 0;
        l.estado = EstadoDaLinha::Conciliada;
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let acoes = componentes_de(&tela, "action");
        assert_eq!(acoes.len(), 1);
        assert_eq!(acoes[0]["actionId"], "nao-paguei");
        assert_eq!(acoes[0]["durable"], true);
        assert!(componentes_de(&tela, "form").is_empty());
    }

    #[test]
    fn detalhe_lista_as_provas_sem_dado_sensivel() {
        let mut l = linha_de_teste("oc9", "Diarista", d("2026-11-28"), 15_000);
        l.provas.push(ProvaDoHub {
            tipo: "comprovante".to_owned(),
            data: d("2026-11-28"),
            valor: Some(15_000),
        });
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let provas = secao(&tela, "provas").unwrap();
        let item = &provas["children"][0]["items"][0];
        assert_eq!(item["title"], "Comprovante");
        assert_eq!(item["subtitle"], "28/11 · R$ 150,00");
    }

    #[test]
    fn nome_de_ciclo_com_ano_fora_de_1_a_9999_e_recusado_sem_aritmetica() {
        for torto in [
            "0000-01", "-001-01", "+001-01", "abcd-01", "2026-13", "2026-1",
        ] {
            assert_eq!(ciclo_do_nome(torto), None, "{torto}");
            assert_eq!(ciclo_da_tela(&format!("ciclo-{torto}")), None, "{torto}");
        }
        assert!(ciclo_do_nome("0001-01").is_some());
        assert!(ciclo_da_tela("ciclo-2026-11").is_some());
    }

    #[test]
    fn o_id_do_detalhe_leva_o_ciclo_e_cabe_no_padrao_do_sdk() {
        let ciclo = Ciclo::do_mes(2026, 11, DiaDeCorte::PADRAO);
        let t = id_da_tela_da_ocorrencia(&ciclo, "Oc_Maiuscula:2026-12");
        assert!(t.starts_with("oc-202611-") && t.len() == 10 + 16, "{t}");
        assert!(
            t.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        );
        assert_eq!(ciclo_da_tela_da_ocorrencia(&t), Some(ciclo));
        // Formatos que não são os de agora (o antigo, mês 13, hash curto, ano zero).
        for torto in [
            "ocorrencia-oc1",
            "oc-202613-0123456789abcdef",
            "oc-202611-0123",
            "oc-000001-0123456789abcdef",
            "oc-202611-0123456789ABCDEF",
        ] {
            assert_eq!(ciclo_da_tela_da_ocorrencia(torto), None, "{torto}");
        }
        assert_eq!(id_de_componente("a b"), format!("x{}", hash16("a b")));
        assert_eq!(id_de_componente("ok_1"), "ok_1");
    }

    #[test]
    fn chave_ignora_versao_hora_e_rodape() {
        let hoje = d("2026-12-01");
        let v = visao(vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)]);
        let a = card(&v, hoje);
        let b = tela_do_ciclo(
            &v,
            LugarNoCarrossel::default(),
            hoje,
            Carimbo {
                versao: 5,
                agora_ms: C.agora_ms + 600_000,
            },
        );
        assert_ne!(a, b);
        assert_eq!(chave_de_conteudo(&a), chave_de_conteudo(&b));
        let v2 = visao(vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 200)]);
        assert_ne!(chave_de_conteudo(&a), chave_de_conteudo(&card(&v2, hoje)));
    }

    #[test]
    fn o_card_do_ciclo_vem_depois_dos_detalhes_e_do_lugar_do_carrossel_so_muda_a_chave_no_group() {
        let v = visao(vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)]);
        let telas = todas_as_telas(&v, &PainelDaRita::default(), d("2026-12-01"));
        let ids: Vec<&str> = telas.iter().map(|(i, _)| i.as_str()).collect();
        assert_eq!(ids, [&det("p1"), "propostas", "ciclo-2026-11"]);
        // Virar `home` muda o conteúdo (o card tem de ser republicado).
        let hoje = d("2026-12-01");
        let casa = tela_do_ciclo(
            &v,
            LugarNoCarrossel {
                home: true,
                borda: None,
            },
            hoje,
            C,
        );
        assert_ne!(chave_de_conteudo(&casa), chave_de_conteudo(&card(&v, hoje)));
    }

    /// Só o texto livre: sem chaves de id, params nem números (o `max` do formulário é centavos).
    fn textos_livres(v: &Value, out: &mut String) {
        match v {
            Value::String(t) => {
                out.push_str(t);
                out.push('\n');
            }
            Value::Array(a) => a.iter().for_each(|x| textos_livres(x, out)),
            Value::Object(m) => {
                for (k, x) in m {
                    if !matches!(
                        k.as_str(),
                        "id" | "screenId" | "actionId" | "name" | "params"
                    ) {
                        textos_livres(x, out);
                    }
                }
            }
            _ => {}
        }
    }

    #[test]
    fn nenhuma_tela_casa_com_dado_sensivel() {
        // CPF, CNPJ, ID do Pix (E + 8 + 12 + 11) e conta: o que nunca pode sair.
        let sensiveis = [
            r"\d{3}\.\d{3}\.\d{3}-\d{2}",
            r"\d{2}\.\d{3}\.\d{3}/\d{4}-\d{2}",
            r"\b\d{11}\b",
            r"\b\d{14}\b",
            r"E\d{8}\d{12}[A-Za-z0-9]{11}",
            r"(?i)ag[êe]ncia|conta corrente|chave pix",
            r"\d{9,}",
            r"\(\d{2}\) ?\d{4,5}-?\d{4}",
            r"[\w.+-]+@[\w-]+\.[a-z]{2,}",
            r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
            r"\b[ED][A-Za-z0-9]{31,32}\b",
        ];
        let hoje = d("2026-12-01");
        let mut l = com_pagamento(
            linha_de_teste("oc9", "Diarista", d("2026-12-04"), 60_000),
            "pg1",
            15_000,
            "2026-11-27",
        );
        l.provas.push(ProvaDoHub {
            tipo: "pluggy".to_owned(),
            data: d("2026-11-27"),
            valor: Some(15_000),
        });
        let v = visao(vec![l]);
        for (_, tela) in todas_as_telas(&v, &PainelDaRita::default(), hoje) {
            let mut texto = String::new();
            textos_livres(&tela, &mut texto);
            for padrao in sensiveis {
                let re = regex::Regex::new(padrao).unwrap();
                assert!(!re.is_match(&texto), "{padrao} casou em {texto}");
            }
        }
    }

    #[test]
    fn textos_livres_do_plano_saem_mascarados() {
        let hoje = d("2026-12-01");
        let sujos = [
            "Fulano (PIX 12345678901)",
            "Beltrano PIX 12345678901)",
            "Cicrana 123.456.789-01",
            "Empresa 12.345.678/0001-90",
            "Zelador (31) 98765-4321",
            "Zelador 31 98765 4321",
            "fulano@exemplo.com",
            "Chave 123e4567-e89b-12d3-a456-426614174000",
            "Pix E12345678202612011230abcdEFGH123",
        ];
        let mut linhas = Vec::new();
        for (i, nome) in sujos.iter().enumerate() {
            let mut l = com_pagamento(
                linha_de_teste(&format!("oc{i}"), nome, d("2026-12-04"), 60_000),
                "pg1",
                15_000,
                "2026-11-27",
            );
            l.centro = Some((*nome).to_owned());
            l.pagamentos[0].origem = (*nome).to_owned();
            l.provas.push(ProvaDoHub {
                tipo: (*nome).to_owned(),
                data: d("2026-11-27"),
                valor: None,
            });
            linhas.push(l);
        }
        let v = visao(linhas);
        let proibidos = [
            r"\d{9,}",
            r"\d{5}-?\d{4}",
            r"@",
            r"(?i)[0-9a-f]{8}-[0-9a-f]{4}",
            r"\b[ED][A-Za-z0-9]{31,32}\b",
            r"\d{3}\.\d{3}",
            r"\d{2}\.\d{3}\.",
        ];
        for (_, tela) in todas_as_telas(&v, &PainelDaRita::default(), hoje) {
            let mut texto = String::new();
            textos_livres(&tela, &mut texto);
            for p in proibidos {
                let re = regex::Regex::new(p).unwrap();
                assert!(!re.is_match(&texto), "{p} casou em {texto}");
            }
        }
    }

    #[test]
    fn mascarar_nao_muda_os_ids_das_telas() {
        let l = linha_de_teste(
            "oc1234567890123",
            "Fulano PIX 12345678901",
            d("2026-12-04"),
            100,
        );
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        assert_eq!(tela["screenId"], id_da_tela_da_linha(&l));
        assert_eq!(
            id_de_componente("oc1234567890123"),
            id_de_componente("oc1234567890123")
        );
    }

    // ------------------------------------------------------------ a Rita (F2)

    use crate::plano::{
        AplicadaDoHub, OpcaoDoHub, OrdemRecenteDoHub, PerguntaDoHub, PropostaDoHub, RascunhoDoHub,
    };

    fn proposta(id: &str, desc: &str) -> PropostaDoHub {
        PropostaDoHub {
            id: id.to_owned(),
            descricao: desc.to_owned(),
            sugeridos: vec![],
            precisa_revisar: false,
            ordem: None,
            exatas_da_ordem: None,
            estado_atual: None,
        }
    }

    fn painel_cheio() -> PainelDaRita {
        PainelDaRita {
            perguntas: vec![PerguntaDoHub {
                id: "busca:o1-p1".to_owned(),
                texto: "Qual das duas DigitalOcean?".to_owned(),
                ordem: "paguei a digitalocean".to_owned(),
                opcoes: vec![
                    OpcaoDoHub {
                        id: "oc1:2026-12".to_owned(),
                        rotulo: "05/12 · R$ 120,00".to_owned(),
                    },
                    OpcaoDoHub {
                        id: "oc2:2026-12".to_owned(),
                        rotulo: "10/12 · R$ 80,00".to_owned(),
                    },
                ],
            }],
            propostas: vec![
                PropostaDoHub {
                    sugeridos: vec!["centro".to_owned()],
                    ordem: Some("paguei a digitalocean".to_owned()),
                    ..proposta("prop_a", "Mudar o centro de DigitalOcean para LG")
                },
                PropostaDoHub {
                    precisa_revisar: true,
                    ..proposta("prop_b", "Conciliar com o movimento de 05/12")
                },
            ],
            rascunhos: vec![],
            aplicadas: vec![AplicadaDoHub {
                alteracao: "alt_1".to_owned(),
                descricao: "Pagamento informado em DigitalOcean: R$ 120,00".to_owned(),
            }],
            ordens: vec![OrdemRecenteDoHub {
                texto: "paguei a digitalocean".to_owned(),
                situacao: SituacaoDaOrdem::Respondida,
                mensagem: "Apliquei o pagamento; falta aprovar o centro".to_owned(),
            }],
        }
    }

    fn acoes_de<'a>(tela: &'a Value, acao: &str) -> Vec<&'a Value> {
        componentes_de(tela, "action")
            .into_iter()
            .filter(|a| a["actionId"] == acao)
            .collect()
    }

    #[test]
    fn o_detalhe_traz_o_campo_de_ordem_com_a_ocorrencia() {
        let l = linha_de_teste("oc1", "Diarista", d("2026-12-04"), 60_000);
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let buscas = componentes_de(&tela, "search");
        assert_eq!(buscas.len(), 1);
        assert_eq!(buscas[0]["actionId"], "ordem");
        assert_eq!(buscas[0]["dictation"], true);
        assert_eq!(buscas[0]["durable"], true);
        assert_eq!(
            buscas[0]["params"],
            json!({"ocorrencia": "oc1", "ciclo": "2026-11"})
        );
    }

    #[test]
    fn o_item_da_rita_so_aparece_quando_ha_algo_e_abre_a_tela_de_propostas() {
        let hoje = d("2026-12-01");
        let v = visao(vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)]);
        let sem = tela_do_ciclo_com(
            &v,
            &PainelDaRita::default(),
            LugarNoCarrossel::default(),
            hoje,
            C,
        );
        assert!(!sem.to_string().contains("\"screenId\":\"propostas\""));
        let com = tela_do_ciclo_com(&v, &painel_cheio(), LugarNoCarrossel::default(), hoje, C);
        let secao_rita = secao(&com, "rita").unwrap();
        let item = &secao_rita["children"][0]["items"][0];
        assert_eq!(item["screenId"], "propostas");
        assert_eq!(item["title"], "2 propostas e 1 pergunta da Rita");
        let mut um = painel_cheio();
        um.propostas.truncate(1);
        um.perguntas.clear();
        let com_um = tela_do_ciclo_com(&v, &um, LugarNoCarrossel::default(), hoje, C);
        assert_eq!(
            secao(&com_um, "rita").unwrap()["children"][0]["items"][0]["title"],
            "1 proposta e 0 perguntas da Rita"
        );
        // Também no detalhe.
        let detalhe = tela_ocorrencia_com(&v.linhas[0], &painel_cheio(), hoje, C);
        assert!(detalhe.to_string().contains("\"screenId\":\"propostas\""));
        // Só ordem respondida, nada pendente: o item leva às respostas.
        let so_ordens = PainelDaRita {
            ordens: painel_cheio().ordens,
            ..PainelDaRita::default()
        };
        let t = tela_do_ciclo_com(&v, &so_ordens, LugarNoCarrossel::default(), hoje, C);
        assert_eq!(
            secao(&t, "rita").unwrap()["children"][0]["items"][0]["title"],
            "Respostas da Rita"
        );
    }

    #[test]
    fn a_tela_de_propostas_tem_perguntas_propostas_e_aplicadas_com_acoes_duraveis() {
        let tela = tela_propostas(&painel_cheio(), C);
        assert_eq!(tela["screenId"], "propostas");
        let ids: Vec<&str> = tela["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["type"] == "section")
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["ordens", "perguntas", "propostas", "aplicadas"]);

        let escolher = acoes_de(&tela, "escolher");
        assert_eq!(escolher.len(), 2);
        assert_eq!(
            escolher[0]["params"],
            json!({"pergunta": "busca:o1-p1", "opcao": "oc1:2026-12"})
        );
        assert_eq!(escolher[0]["label"], "05/12 · R$ 120,00");
        let aprovar = acoes_de(&tela, "aprovar");
        let descartar = acoes_de(&tela, "descartar");
        assert_eq!(
            aprovar.len(),
            1,
            "a que precisa revisar não oferece Aprovar"
        );
        assert_eq!(aprovar[0]["params"], json!({"proposta": "prop_a"}));
        assert_eq!(descartar.len(), 2);
        let desfazer = acoes_de(&tela, "desfazer-rita");
        assert_eq!(desfazer.len(), 1);
        assert_eq!(desfazer[0]["params"], json!({"alteracao": "alt_1"}));
        assert!(
            desfazer[0]["confirm"]
                .as_str()
                .unwrap()
                .starts_with("Desfazer: ")
        );
        for a in escolher
            .iter()
            .chain(&aprovar)
            .chain(&descartar)
            .chain(&desfazer)
        {
            assert_eq!(a["durable"], true);
        }
        let texto = tela.to_string();
        assert!(texto.contains("sugerido pela Rita: centro"), "{texto}");
        assert!(texto.contains("precisa revisar"), "{texto}");
    }

    #[test]
    fn a_tela_de_propostas_mostra_ate_12_abertas_e_10_aplicadas() {
        let painel = PainelDaRita {
            propostas: (0..15)
                .map(|i| proposta(&format!("p{i}"), "Conciliar"))
                .collect(),
            aplicadas: (0..14)
                .map(|i| AplicadaDoHub {
                    alteracao: format!("a{i}"),
                    descricao: "Pagamento".to_owned(),
                })
                .collect(),
            ..PainelDaRita::default()
        };
        let tela = tela_propostas(&painel, C);
        assert_eq!(acoes_de(&tela, "aprovar").len(), 12);
        assert_eq!(acoes_de(&tela, "desfazer-rita").len(), 10);
        assert!(tela.to_string().contains("mais 3 depois de decidir estas"));
    }

    #[test]
    fn ordem_que_falhou_aparece_com_o_motivo_e_sem_nada_a_tela_diz_que_esta_vazio() {
        let painel = PainelDaRita {
            ordens: vec![OrdemRecenteDoHub {
                texto: "paguei a luz".to_owned(),
                situacao: SituacaoDaOrdem::Falhou,
                mensagem:
                    "a Rita não está configurada (sbf rita ordens chave anthropic|openrouter)"
                        .to_owned(),
            }],
            ..PainelDaRita::default()
        };
        let tela = tela_propostas(&painel, C);
        let item = &secao(&tela, "ordens").unwrap()["children"][0]["items"][0];
        assert_eq!(item["status"], "critical");
        assert!(
            item["subtitle"]
                .as_str()
                .unwrap()
                .contains("não está configurada")
        );
        let vazia = tela_propostas(&PainelDaRita::default(), C);
        assert_eq!(texto_de(&vazia, "vazio").unwrap(), "Nada pendente da Rita.");
    }

    #[test]
    fn tudo_o_que_vem_da_rita_sai_mascarado() {
        let sujo = "Fulano PIX 12345678901 fulano@exemplo.com E12345678202612011230abcdEFGH123";
        let painel = PainelDaRita {
            perguntas: vec![PerguntaDoHub {
                id: "q1".to_owned(),
                texto: sujo.to_owned(),
                ordem: sujo.to_owned(),
                opcoes: vec![OpcaoDoHub {
                    id: "o1".to_owned(),
                    rotulo: sujo.to_owned(),
                }],
            }],
            propostas: vec![PropostaDoHub {
                sugeridos: vec![sujo.to_owned()],
                ordem: Some(sujo.to_owned()),
                ..proposta("p1", sujo)
            }],
            rascunhos: vec![],
            aplicadas: vec![AplicadaDoHub {
                alteracao: "a1".to_owned(),
                descricao: sujo.to_owned(),
            }],
            ordens: vec![OrdemRecenteDoHub {
                texto: sujo.to_owned(),
                situacao: SituacaoDaOrdem::Respondida,
                mensagem: sujo.to_owned(),
            }],
        };
        let v = visao(vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)]);
        for (_, tela) in todas_as_telas(&v, &painel, d("2026-12-01")) {
            let mut texto = String::new();
            textos_livres(&tela, &mut texto);
            for p in [r"\d{9,}", r"@", r"\b[ED][A-Za-z0-9]{31,32}\b"] {
                let re = regex::Regex::new(p).unwrap();
                assert!(!re.is_match(&texto), "{p} casou em {texto}");
            }
        }
    }

    #[test]
    fn proposta_que_precisa_revisar_mostra_o_estado_atual_da_ocorrencia() {
        let painel = PainelDaRita {
            propostas: vec![PropostaDoHub {
                precisa_revisar: true,
                estado_atual: Some("falta R$ 600,00, centro LG".to_owned()),
                ..proposta("prop_b", "Mudar o centro para Samsung")
            }],
            ..PainelDaRita::default()
        };
        let tela = tela_propostas(&painel, C);
        let texto = tela.to_string();
        assert!(
            texto.contains("precisa revisar")
                && texto.contains("agora: falta R$ 600,00, centro LG"),
            "{texto}"
        );
        assert!(!texto.contains("peça de novo à Rita"), "{texto}");
    }

    fn exata(id: &str, revisar: bool) -> PropostaDoHub {
        PropostaDoHub {
            exatas_da_ordem: Some("busca:o9".to_owned()),
            estado_atual: None,
            precisa_revisar: revisar,
            ordem: Some("procura para trás os outros Pix da Josi".to_owned()),
            ..proposta(id, "Conciliar o Pix de 05/12 com Diarista: R$ 150,00")
        }
    }

    #[test]
    fn as_exatas_do_para_tras_vem_juntas_com_uma_action_de_exatas_alem_das_individuais() {
        let painel = PainelDaRita {
            propostas: vec![
                proposta("avulsa", "Mudar o centro para LG"),
                exata("e1", false),
                exata("e2", false),
                exata("e3", true),
            ],
            ..PainelDaRita::default()
        };
        let tela = tela_propostas(&painel, C);
        let conjuntos = acoes_de(&tela, "aprovar-exatas");
        assert_eq!(conjuntos.len(), 1, "uma action só para o conjunto");
        assert_eq!(conjuntos[0]["label"], "Aprovar as 2 exatas");
        assert_eq!(conjuntos[0]["durable"], true);
        assert_eq!(conjuntos[0]["params"], json!({"ordem": "busca:o9"}));
        // As individuais seguem: duas exatas válidas e a avulsa; a que mudou só tem Descartar.
        let aprovar = acoes_de(&tela, "aprovar");
        let ids: Vec<&Value> = aprovar.iter().map(|a| &a["params"]["proposta"]).collect();
        assert_eq!(ids, [&json!("e1"), &json!("e2"), &json!("avulsa")]);
        assert_eq!(acoes_de(&tela, "descartar").len(), 4);
        // O conjunto vem antes da avulsa, e o texto da que mudou pede revisão.
        let todas = serde_json::to_string(&tela).unwrap();
        assert!(todas.find("aprovar-exatas").unwrap() < todas.find("\"avulsa\"").unwrap());
        assert!(todas.contains("precisa revisar"));
        // Os ids de componente não se repetem.
        let mut ids_de_componente: Vec<String> = Vec::new();
        for tipo in ["action", "text"] {
            for c in componentes_de(&tela, tipo) {
                ids_de_componente.push(c["id"].as_str().unwrap().to_owned());
            }
        }
        let total = ids_de_componente.len();
        ids_de_componente.sort();
        ids_de_componente.dedup();
        assert_eq!(ids_de_componente.len(), total);
    }

    #[test]
    fn com_uma_exata_so_nao_ha_action_de_exatas() {
        let painel = PainelDaRita {
            propostas: vec![exata("e1", false), exata("e2", true)],
            ..PainelDaRita::default()
        };
        let tela = tela_propostas(&painel, C);
        assert!(acoes_de(&tela, "aprovar-exatas").is_empty());
        assert_eq!(acoes_de(&tela, "aprovar").len(), 1);
    }

    #[test]
    fn rascunho_de_padrao_e_so_texto_sem_botao_de_aprovar() {
        let painel = PainelDaRita {
            rascunhos: vec![RascunhoDoHub {
                ordem: "procura para trás os outros Pix da Josi".to_owned(),
            }],
            ..PainelDaRita::default()
        };
        let tela = tela_propostas(&painel, C);
        let s = secao(&tela, "rascunhos").expect("seção dos rascunhos");
        let texto = s.to_string();
        assert!(texto.contains("Rascunho de padrão criado; ative na janela"));
        assert!(!texto.contains("\"type\":\"action\""), "sem botão: {texto}");
        assert!(componentes_de(&tela, "action").is_empty());
        // Só o rascunho: o item da Tela inicial leva às respostas, sem contar como proposta.
        let inicial = tela_do_ciclo_com(
            &visao(vec![]),
            &painel,
            LugarNoCarrossel::default(),
            d("2026-12-01"),
            C,
        );
        assert_eq!(
            inicial
                .to_string()
                .matches("\"screenId\":\"propostas\"")
                .count(),
            1
        );
        assert!(inicial.to_string().contains("Respostas da Rita"));
    }

    #[test]
    fn exatas_e_rascunho_saem_mascarados_com_id_do_pix_de_32_e_33_caracteres() {
        let sujo = "Josi 123.456.789-01 E18236120202612011234abcdef0123x \
                    E18236120202612011234abcdef0123xZ josi@exemplo.com";
        let painel = PainelDaRita {
            propostas: vec![
                PropostaDoHub {
                    ordem: Some(sujo.to_owned()),
                    ..exata("e1", false)
                },
                PropostaDoHub {
                    descricao: sujo.to_owned(),
                    ..exata("e2", false)
                },
            ],
            rascunhos: vec![RascunhoDoHub {
                ordem: sujo.to_owned(),
            }],
            ..PainelDaRita::default()
        };
        let tela = tela_propostas(&painel, C);
        let mut texto = String::new();
        textos_livres(&tela, &mut texto);
        for p in [r"\d{9,}", r"@", r"\b[ED][A-Za-z0-9]{31,32}\b"] {
            let re = regex::Regex::new(p).unwrap();
            assert!(!re.is_match(&texto), "{p} casou em {texto}");
        }
    }

    // ------------------------------------------------------------------ pausadas

    fn com_pausadas(linhas: Vec<LinhaDoHub>, pausadas: Vec<LinhaDoHub>) -> VisaoDoCiclo {
        VisaoDoCiclo {
            pausadas,
            ..visao(linhas)
        }
    }

    fn componentes(tela: &Value) -> &Vec<Value> {
        tela["components"].as_array().unwrap()
    }

    #[test]
    fn as_pausadas_ficam_no_fim_do_card_recolhidas_com_o_resumo_e_o_previsto() {
        let v = com_pausadas(
            vec![no_grupo(
                linha_de_teste("a", "Aluguel", d("2026-12-05"), 100_000),
                "Essencial",
                None,
            )],
            vec![
                no_grupo(
                    pausada_de_teste(
                        "p1",
                        "Psicóloga",
                        d("2026-12-08"),
                        40_000,
                        "12/2026",
                        "agora quem paga é ela",
                    ),
                    "Essencial",
                    None,
                ),
                no_grupo(
                    pausada_de_teste("p2", "Revista", d("2026-12-10"), 3_000, "12/2026", "viagem"),
                    "Lar",
                    None,
                ),
            ],
        );
        let tela = card(&v, d("2026-12-01"));
        let cs = componentes(&tela);
        // A última seção é a das Pausadas, logo antes do rodapé; as de grupo vêm antes.
        let secoes: Vec<&Value> = cs.iter().filter(|c| c["type"] == "section").collect();
        assert_eq!(secoes.last().unwrap()["id"], "pausadas");
        assert_eq!(cs.last().unwrap()["id"], ID_DO_RODAPE);
        let posicao = cs.iter().position(|c| c["id"] == "pausadas").unwrap();
        assert_eq!(posicao, cs.len() - 2, "no fim, só o rodapé depois");
        let p = secao(&tela, "pausadas").unwrap();
        assert_eq!(p["title"], "Pausadas");
        assert_eq!(p["collapsed"], true);
        assert_eq!(p["summary"], "2 pausadas · R$ 430,00 previsto");
        let itens = p["children"][0]["items"].as_array().unwrap();
        assert_eq!(itens.len(), 2);
        assert_eq!(itens[0]["title"], "Psicóloga");
        let sub = itens[0]["subtitle"].as_str().unwrap();
        assert!(
            sub.contains("previsto R$ 400,00")
                && sub.contains("a pagar R$ 0")
                && sub.contains("agora quem paga é ela"),
            "{sub}"
        );
        assert_eq!(itens[0]["screenId"], id_da_tela_da_linha(&v.pausadas[0]));
        // As pausadas não viram seção de grupo, mesmo as de um grupo que só elas têm.
        let de_grupo = secoes
            .iter()
            .filter(|c| c["id"].as_str().is_some_and(|i| i.starts_with("g-")))
            .count();
        assert_eq!(de_grupo, 1, "só o grupo do aluguel");
        assert_sem_tres_niveis(&tela);
    }

    #[test]
    fn a_pausada_nao_entra_no_falta_pagar_nem_no_checklist_nem_no_total() {
        let so_saidas = visao(vec![no_grupo(
            linha_de_teste("a", "Aluguel", d("2026-12-05"), 100_000),
            "Essencial",
            None,
        )]);
        let com = com_pausadas(
            so_saidas.linhas.clone(),
            vec![no_grupo(
                pausada_de_teste("p1", "Psicóloga", d("2026-12-08"), 40_000, "12/2026", "x"),
                "Essencial",
                None,
            )],
        );
        assert_eq!(
            totais(&com, d("2026-12-01")),
            totais(&so_saidas, d("2026-12-01"))
        );
        let tela = card(&com, d("2026-12-01"));
        assert_eq!(
            tela["components"][1]["value"],
            json!(1000.0),
            "Falta pagar só do aluguel"
        );
        // O checklist só tem o que está em aberto nas saídas.
        let ck = tela.to_string();
        assert_eq!(ck.matches("\"type\":\"checklist\"").count(), 1);
        let grupo = componentes(&tela)
            .iter()
            .find(|c| {
                c["type"] == "section" && c["id"].as_str().is_some_and(|i| i.starts_with("g-"))
            })
            .unwrap();
        let itens_do_checklist = grupo["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["type"] == "checklist")
            .unwrap()["groups"][0]["items"]
            .as_array()
            .unwrap();
        assert_eq!(itens_do_checklist.len(), 1);
        // O nome da pausada só aparece na seção Pausadas.
        assert_eq!(ck.matches("Psicóloga").count(), 1);
    }

    #[test]
    fn ciclo_so_com_pausadas_diz_que_nao_ha_saida_e_mostra_as_pausadas() {
        let v = com_pausadas(
            vec![],
            vec![pausada_de_teste(
                "p1",
                "Psicóloga",
                d("2026-12-08"),
                40_000,
                "12/2026",
                "x",
            )],
        );
        let tela = card(&v, d("2026-12-01"));
        assert_eq!(
            texto_de(&tela, "vazio").as_deref(),
            Some("Nenhuma saída prevista neste ciclo")
        );
        assert_eq!(
            secao(&tela, "pausadas").unwrap()["summary"],
            "1 pausada · R$ 400,00 previsto"
        );
    }

    #[test]
    fn sem_pausadas_nao_ha_secao() {
        let v = visao(vec![linha_de_teste(
            "a",
            "Aluguel",
            d("2026-12-05"),
            100_000,
        )]);
        assert!(secao(&card(&v, d("2026-12-01")), "pausadas").is_none());
    }

    #[test]
    fn o_detalhe_da_pausada_diz_desde_quando_e_por_que_e_mantem_o_paguei() {
        let mut l = pausada_de_teste(
            "p1",
            "Psicóloga",
            d("2026-12-08"),
            40_000,
            "08/2026",
            "agora quem paga é ela",
        );
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        assert_eq!(
            texto_de(&tela, "pausa").as_deref(),
            Some("Pausada desde 08/2026 — agora quem paga é ela")
        );
        let texto = tela.to_string();
        assert!(texto.contains("\"type\":\"form\""), "o Paguei continua");
        assert!(texto.contains("pausada · informado"), "{texto}");
        // Com fim: diz até quando (exclusivo).
        l.pausa.as_mut().unwrap().ate = Some("11/2026".to_owned());
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        assert_eq!(
            texto_de(&tela, "pausa").as_deref(),
            Some("Pausada desde 08/2026 até 11/2026 (sem incluir 11/2026) — agora quem paga é ela")
        );
        // Uma linha comum não tem o texto.
        let comum = linha_de_teste("a", "Aluguel", d("2026-12-05"), 100_000);
        assert!(texto_de(&tela_ocorrencia(&comum, d("2026-12-01"), C), "pausa").is_none());
    }

    #[test]
    fn o_motivo_com_cpf_ou_chave_pix_sai_mascarado_no_card_e_no_detalhe() {
        let sujo = "paga ela, CPF 123.456.789-01, pix 12345678901, a@b.com";
        let l = pausada_de_teste("p1", "Psicóloga", d("2026-12-08"), 40_000, "08/2026", sujo);
        let v = com_pausadas(vec![], vec![l.clone()]);
        for (nome, tela) in [
            ("card", card(&v, d("2026-12-01"))),
            ("detalhe", tela_ocorrencia(&l, d("2026-12-01"), C)),
        ] {
            let texto = tela.to_string();
            for cru in ["123.456.789-01", "12345678901", "a@b.com"] {
                assert!(!texto.contains(cru), "{nome} vazou {cru}: {texto}");
            }
            assert!(texto.contains("paga ela"), "{nome}");
            assert!(texto.contains(crate::privacidade::MASCARA), "{nome}");
        }
    }

    #[test]
    fn o_nome_da_pausada_tambem_sai_mascarado() {
        let l = pausada_de_teste(
            "p1",
            "Fulano PIX 12345678901",
            d("2026-12-08"),
            40_000,
            "08/2026",
            "x",
        );
        let tela = card(&com_pausadas(vec![], vec![l]), d("2026-12-01"));
        assert!(!tela.to_string().contains("12345678901"));
    }

    #[test]
    fn as_pausadas_passando_de_cem_viram_mais_n() {
        let pausadas: Vec<LinhaDoHub> = (0..120)
            .map(|i| {
                pausada_de_teste(
                    &format!("p{i}"),
                    &format!("P{i}"),
                    d("2026-12-08"),
                    100,
                    "08/2026",
                    "x",
                )
            })
            .collect();
        let tela = card(&com_pausadas(vec![], pausadas), d("2026-12-01"));
        let itens = secao(&tela, "pausadas").unwrap()["children"][0]["items"]
            .as_array()
            .unwrap();
        assert_eq!(itens.len(), MAXIMO_POR_LISTA);
        assert_eq!(itens.last().unwrap()["title"], "mais 21");
    }

    #[test]
    fn o_ensaio_publica_o_detalhe_da_pausada_do_ciclo_corrente() {
        use crate::falso::PlanoFalso;
        let hoje = d("2026-12-01");
        let plano = PlanoFalso::novo(
            hoje,
            vec![
                linha_de_teste("a", "Aluguel", d("2026-12-05"), 100_000),
                pausada_de_teste("p1", "Psicóloga", d("2026-12-08"), 40_000, "12/2026", "x"),
            ],
        );
        let telas = telas_da_janela(&plano, &PainelDaRita::default(), hoje, C).unwrap();
        let p = plano.linha("p1").unwrap();
        assert!(telas.iter().any(|(id, _)| *id == id_da_tela_da_linha(&p)));
        let card = &telas.last().unwrap().1;
        assert!(secao(card, "pausadas").is_some());
    }

    // ------------------------------------------------------------------ pausar e retomar pelo detalhe

    fn forms_de<'a>(tela: &'a Value, acao: &str) -> Vec<&'a Value> {
        componentes_de(tela, "form")
            .into_iter()
            .filter(|f| f["actionId"] == acao)
            .collect()
    }

    #[test]
    fn o_detalhe_de_quem_nao_esta_paga_nem_pausada_traz_pausar_daqui_para_frente() {
        let l = linha_de_teste("oc9", "Luz", d("2026-12-04"), 10_000);
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let f = forms_de(&tela, "pausar");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0]["submitLabel"], "Pausar daqui para frente");
        assert_eq!(f[0]["durable"], true);
        assert_eq!(
            f[0]["params"],
            json!({"ocorrencia": "oc9", "revisao": l.revisao})
        );
        assert!(f[0]["confirm"].as_str().unwrap().contains("Pausar"));
        // Um campo de texto opcional, o motivo.
        assert_eq!(
            f[0]["fields"],
            json!([{"name": "motivo", "label": "Motivo", "kind": "text", "required": false, "maxLength": 200}])
        );
        // Não oferece retomar a quem não está pausada.
        assert!(forms_de(&tela, "retomar").is_empty());
        assert!(
            componentes_de(&tela, "action")
                .iter()
                .all(|a| a["actionId"] != "retomar")
        );
    }

    #[test]
    fn paga_pausada_e_conciliada_nao_oferecem_pausar() {
        let paga = paga_de_teste("p", "Luz", "2026-12-04", 10_000);
        let pausada = pausada_de_teste("q", "Luz", d("2026-12-04"), 10_000, "12/2026", "x");
        let mut conciliada = linha_de_teste("r", "Luz", d("2026-11-28"), 10_000);
        conciliada.estado = EstadoDaLinha::Conciliada;
        conciliada.conciliado = 10_000;
        conciliada.falta = 0;
        for l in [paga, pausada, conciliada] {
            let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
            assert!(forms_de(&tela, "pausar").is_empty(), "{}", l.id);
        }
    }

    fn botoes_de<'a>(tela: &'a Value, acao: &str) -> Vec<&'a Value> {
        componentes_de(tela, "action")
            .into_iter()
            .filter(|a| a["actionId"] == acao)
            .collect()
    }

    #[test]
    fn a_pausada_oferece_retomar_nos_meses_seguintes_e_desfazer_a_pausa_no_mes_em_que_ela_comeca() {
        let mut l = pausada_de_teste("q", "Luz", d("2026-12-04"), 10_000, "08/2026", "x");
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let retomar = botoes_de(&tela, "retomar");
        assert_eq!(retomar.len(), 1);
        assert_eq!(retomar[0]["label"], "Retomar a partir deste mês");
        assert_eq!(retomar[0]["durable"], true);
        assert_eq!(
            retomar[0]["params"],
            json!({"ocorrencia": "q", "revisao": l.revisao})
        );
        assert!(botoes_de(&tela, "desfazer-pausa").is_empty());
        // O Paguei continua e Pausar não.
        assert_eq!(forms_de(&tela, "paguei").len(), 1);
        assert!(forms_de(&tela, "pausar").is_empty());
        // No mês em que a pausa começa, o botão vira "Desfazer a pausa" (remove a pausa inteira).
        l.pausa.as_mut().unwrap().comeca_neste_mes = true;
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        assert!(botoes_de(&tela, "retomar").is_empty());
        let desfazer = botoes_de(&tela, "desfazer-pausa");
        assert_eq!(desfazer.len(), 1);
        assert_eq!(desfazer[0]["label"], "Desfazer a pausa");
        assert_eq!(desfazer[0]["durable"], true);
        assert_eq!(
            desfazer[0]["params"],
            json!({"ocorrencia": "q", "revisao": l.revisao})
        );
    }

    #[test]
    fn parcial_ou_com_pagamento_nao_oferece_pausar_e_a_pausada_nao_tem_faixa_de_pago() {
        let mut parcial = linha_de_teste("a", "Luz", d("2026-12-04"), 10_000);
        parcial.estado = EstadoDaLinha::Parcial;
        parcial.informado = 4_000;
        parcial.falta = 6_000;
        assert!(forms_de(&tela_ocorrencia(&parcial, d("2026-12-01"), C), "pausar").is_empty());
        let mut a_conferir = linha_de_teste("b", "Luz", d("2026-12-04"), 10_000);
        a_conferir.conciliado = 3_000;
        assert!(forms_de(&tela_ocorrencia(&a_conferir, d("2026-12-01"), C), "pausar").is_empty());

        let pausada = pausada_de_teste("q", "Luz", d("2026-12-04"), 10_000, "08/2026", "viagem");
        let tela = tela_ocorrencia(&pausada, d("2026-12-01"), C);
        let metrica = tela["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["type"] == "metric")
            .unwrap();
        assert!(
            metrica.get("band").is_none(),
            "sem faixa de pago: {metrica}"
        );
        assert!(metrica.get("max").is_none(), "sem barra: {metrica}");
        assert_eq!(
            texto_de(&tela, "pausa").as_deref(),
            Some("Pausada desde 08/2026 — viagem")
        );
    }

    #[test]
    fn o_detalhe_sem_valor_diz_sem_valor_definido_sem_faixa_critica_e_mantem_o_paguei() {
        let mut l = linha_de_teste("oc9", "Diarista", d("2026-10-04"), 0);
        l.previsto = None;
        l.falta = 0;
        l.estado = EstadoDaLinha::EmAtraso;
        let tela = tela_ocorrencia(&l, d("2026-12-01"), C);
        let metrica = tela["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["type"] == "metric")
            .unwrap();
        assert!(
            metrica["label"]
                .as_str()
                .unwrap()
                .contains("sem valor definido")
        );
        assert!(metrica.get("band").is_none(), "nada de Crítico: {metrica}");
        let texto = tela.to_string();
        assert!(!texto.contains("em atraso"), "{texto}");
        assert_eq!(forms_de(&tela, "paguei").len(), 1);
        // Com valor, continua a faixa.
        let com_valor = tela_ocorrencia(
            &linha_de_teste("oc8", "Luz", d("2026-10-04"), 10_000),
            d("2026-12-01"),
            C,
        );
        assert!(texto_da_faixa(&com_valor).is_some());
    }

    fn texto_da_faixa(tela: &Value) -> Option<String> {
        tela["components"]
            .as_array()?
            .iter()
            .find(|c| c["type"] == "metric")?["band"]
            .as_str()
            .map(str::to_owned)
    }

    #[test]
    fn com_o_banco_cego_o_vencido_nao_aparece_como_atraso() {
        let hoje = d("2026-12-01");
        let mut luz = linha_de_teste("a1", "Luz", d("2026-11-25"), 12_000);
        luz.estado = EstadoDaLinha::EmAtraso;
        luz.banco_cego = Some(crate::plano::BancoCego { dias: Some(4) });
        let mut futura = linha_de_teste("a2", "Agua", d("2026-12-09"), 5_000);
        futura.banco_cego = luz.banco_cego;
        let v = visao(vec![luz.clone(), futura]);
        let t = totais(&v, hoje);
        assert_eq!((t.em_atraso_n, t.sem_coleta, t.falta), (0, 12_000, 17_000));
        let tela = card(&v, hoje).to_string();
        assert_eq!(
            tela.matches("banco sem coleta há 4 dias").count(),
            1,
            "{tela}"
        );
        assert!(!tela.contains("critical"), "{tela}");
        let detalhe = tela_ocorrencia(&luz, hoje, C).to_string();
        assert!(detalhe.contains("banco sem coleta há 4 dias"), "{detalhe}");
        assert!(
            !detalhe.contains("em atraso") && !detalhe.contains("critical"),
            "{detalhe}"
        );
    }
}
