//! As Telas do SBF no Hub: funções puras que viram o JSON do contrato do SDK (0.6 mais as
//! extensões do 0.7: `form`, `list.items[].screenId` e `durable`). Dinheiro entra em centavos e só
//! o `metric.value` sai em reais. Sem relógio, sem rede, sem banco: o instante vem em [`Carimbo`].
//!
//! Nada aqui leva CPF, CNPJ, conta, chave Pix nem ID do Pix: a [`LinhaDoHub`] não tem esses campos
//! e os textos livres (nome, centro) são o que o usuário escreveu.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use sbf_livro::Data;

use crate::formato::{brl, cortar, dia_mes, dia_mes_ano, hora_minuto, iso_utc};
use crate::plano::{
    EstadoDaLinha, LinhaDoHub, PagamentoDoHub, PainelDaRita, PropostaDoHub, ProvaDoHub,
    SituacaoDaOrdem, VisaoDoCiclo,
};
use crate::privacidade::mascarar_texto;

/// O `screenId` da Tela inicial.
pub const TELA_INICIAL: &str = "falta-pagar";
/// O `screenId` da Tela de propostas da Rita.
pub const TELA_PROPOSTAS: &str = "propostas";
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
/// Quantos itens cabem numa lista (limite do SDK).
pub const MAXIMO_POR_LISTA: usize = 100;
/// Quantas Telas de detalhe a ponte publica no máximo (o Gateway aceita 300 por plugin).
pub const MAXIMO_DE_DETALHES: usize = 250;

/// De que versão e instante é a Tela.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carimbo {
    /// A `version` (relógio em ms, crescente).
    pub versao: i64,
    /// Quando foi lida, em ms Unix.
    pub agora_ms: i64,
}

/// A seção de uma linha na Tela inicial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Secao {
    /// Em atraso de ciclos anteriores.
    Anteriores,
    /// Em atraso dentro do ciclo.
    Atraso,
    /// Vence hoje.
    Hoje,
    /// Próximas.
    Proximas,
    /// Pagas no ciclo.
    Pagas,
}

impl Secao {
    const fn id(self) -> &'static str {
        match self {
            Self::Anteriores => "anteriores",
            Self::Atraso => "atraso",
            Self::Hoje => "hoje",
            Self::Proximas => "proximas",
            Self::Pagas => "pagas",
        }
    }

    const fn titulo(self) -> &'static str {
        match self {
            Self::Anteriores => "Em atraso de ciclos anteriores",
            Self::Atraso => "Em atraso",
            Self::Hoje => "Vence hoje",
            Self::Proximas => "Próximas",
            Self::Pagas => "Pagas no ciclo",
        }
    }

    const fn status(self) -> &'static str {
        match self {
            Self::Anteriores | Self::Atraso => "critical",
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

/// Em que seção da Tela inicial cai uma linha **do ciclo**.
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

/// Os números da Tela inicial (e do resumo das 8h).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Totais {
    /// Falta pagar de tudo (ciclo e atrasadas de antes), centavos.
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
}

/// As linhas da visão, cada uma com a sua seção. As atrasadas de antes que já não faltam nada
/// ficam de fora.
fn classificadas(v: &VisaoDoCiclo, hoje: Data) -> Vec<(Secao, &LinhaDoHub)> {
    let mut out: Vec<(Secao, &LinhaDoHub)> = v
        .atrasadas_de_antes
        .iter()
        .filter(|l| l.falta > 0)
        .map(|l| (Secao::Anteriores, l))
        .collect();
    out.extend(v.linhas.iter().map(|l| (secao_de(l, hoje), l)));
    // Cada seção por vencimento (a ordenação é estável: o plano decide o desempate).
    out.sort_by_key(|(_, l)| l.vencimento);
    out
}

/// Soma a visão (D7).
#[must_use]
pub fn totais(v: &VisaoDoCiclo, hoje: Data) -> Totais {
    let mut t = Totais::default();
    for (secao, l) in classificadas(v, hoje) {
        t.falta += l.falta;
        t.previsto += l.previsto.unwrap_or(0);
        t.a_conferir += l.a_conferir;
        // Só o que ainda está em aberto pesa: falta pagar, ou nem valor tem e ninguém pagou. O
        // valor incerto de uma ocorrência já paga não torna o total uma estimativa.
        let em_aberto =
            l.falta > 0 || (l.previsto.is_none() && l.informado == 0 && l.conciliado == 0);
        t.estimativa |= l.sem_valor_confirmado && em_aberto;
        match secao {
            Secao::Anteriores | Secao::Atraso => {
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

fn hash16(id: &str) -> String {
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

/// O `screenId` da Tela de detalhe de uma ocorrência (`^[a-z][a-z0-9-]{0,63}$`).
#[must_use]
pub fn id_da_tela_da_ocorrencia(id: &str) -> String {
    let minusculo = !id.is_empty()
        && id.len() <= 50
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if minusculo {
        format!("ocorrencia-{id}")
    } else {
        format!("ocorrencia-{}", hash16(id))
    }
}

fn rotulo_do_estado(e: EstadoDaLinha) -> &'static str {
    match e {
        EstadoDaLinha::Prevista => "prevista",
        EstadoDaLinha::Parcial => "paga em parte",
        EstadoDaLinha::PagoInformado => "pago informado, a conferir",
        EstadoDaLinha::Conciliada => "conciliada",
        EstadoDaLinha::EmAtraso => "em atraso",
        EstadoDaLinha::Adiada => "adiada",
    }
}

fn reais(centavos: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let r = centavos as f64 / 100.0;
    r
}

fn subtitulo(l: &LinhaDoHub, secao: Secao) -> String {
    let mut partes = vec![format!("vence {}", dia_mes(l.vencimento))];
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
        "status": secao.status(),
        "trailing": cortar(&if secao == Secao::Pagas { "pago".to_owned() } else { brl(l.falta) }, 40),
        "screenId": id_da_tela_da_ocorrencia(&l.id),
    })
}

fn secao_json(secao: Secao, linhas: &[&LinhaDoHub], truncou: &mut usize) -> Value {
    let mut itens: Vec<Value> = linhas.iter().map(|l| item_da_lista(l, secao)).collect();
    if itens.len() > MAXIMO_POR_LISTA {
        let mais = itens.len() - (MAXIMO_POR_LISTA - 1);
        itens.truncate(MAXIMO_POR_LISTA - 1);
        itens.push(json!({
            "id": "mais",
            "title": format!("mais {mais}"),
            "status": "neutral",
        }));
        *truncou += mais;
    }
    let mut filhos =
        vec![json!({"type": "list", "id": format!("l-{}", secao.id()), "items": itens})];
    if secao == Secao::Anteriores {
        let subtotal: i64 = linhas.iter().map(|l| l.falta).sum();
        filhos.push(json!({
            "type": "text",
            "id": "subtotal-anteriores",
            "text": format!("Subtotal em atraso: {}", brl(subtotal)),
            "style": "caption",
        }));
    }
    json!({"type": "section", "id": secao.id(), "title": secao.titulo(), "children": filhos})
}

fn cabecalho(titulo: &str, c: Carimbo) -> Map<String, Value> {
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
    });
    if let Some(o) = ocorrencia {
        c["params"] = json!({"ocorrencia": o});
    }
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

/// A Tela inicial, `falta-pagar`, sem nada da Rita para mostrar (só o campo de ordem).
#[must_use]
pub fn tela_falta_pagar(v: &VisaoDoCiclo, hoje: Data, c: Carimbo) -> Value {
    tela_falta_pagar_com(v, &PainelDaRita::default(), hoje, c)
}

/// A Tela inicial, `falta-pagar`, com o campo de ordem e, se a Rita deixou algo, o item que abre
/// a Tela de propostas.
#[must_use]
pub fn tela_falta_pagar_com(
    v: &VisaoDoCiclo,
    painel: &PainelDaRita,
    hoje: Data,
    c: Carimbo,
) -> Value {
    let t = totais(v, hoje);
    let tudo = classificadas(v, hoje);
    let band = if t.em_atraso > 0 {
        "critical"
    } else if t.vence_hoje > 0 {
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
    let apoio = format!(
        "{} em atraso · {} vencem hoje · {} informados, a conferir",
        brl(t.em_atraso),
        brl(t.vence_hoje),
        brl(t.a_conferir)
    );
    let mut componentes = vec![
        json!({
            "type": "text", "id": "titulo", "style": "title",
            "text": format!("Falta pagar · ciclo {} a {}", dia_mes(v.inicio), dia_mes(v.fim)),
        }),
        metrica,
        json!({"type": "text", "id": "apoio", "style": "caption", "text": apoio}),
        campo_de_ordem(None),
    ];
    componentes.extend(secao_da_rita(painel));
    let mut truncou = 0usize;
    for secao in [
        Secao::Anteriores,
        Secao::Atraso,
        Secao::Hoje,
        Secao::Proximas,
        Secao::Pagas,
    ] {
        let linhas: Vec<&LinhaDoHub> = tudo
            .iter()
            .filter(|(s, _)| *s == secao)
            .map(|(_, l)| *l)
            .collect();
        if !linhas.is_empty() {
            componentes.push(secao_json(secao, &linhas, &mut truncou));
        }
    }
    if tudo.is_empty() {
        componentes.push(
            json!({"type": "text", "id": "vazio", "text": "Nenhum compromisso em aberto no ciclo"}),
        );
    }
    let mut rodape = format!("lida às {}", hora_minuto(c.agora_ms));
    if truncou > 0 {
        rodape.push_str(&format!(" · mais {truncou} na janela do computador"));
    }
    componentes.push(json!({
        "type": "text", "id": ID_DO_RODAPE, "style": "caption", "text": rodape,
    }));
    let mut tela = cabecalho("Falta pagar", c);
    tela.insert("screenId".into(), json!(TELA_INICIAL));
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

fn formulario_paguei(l: &LinhaDoHub, hoje: Data) -> Value {
    let mut valor = json!({
        "name": "valor", "label": "Valor", "kind": "money", "min": 1, "max": 100_000_000,
    });
    if l.falta > 0 {
        valor["initial"] = json!(l.falta);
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
            {"name": "data", "label": "Data", "kind": "date", "initial": hoje.to_string(), "max": hoje.to_string()},
        ],
    })
}

fn curto(id: &str) -> String {
    if so_seguro(id) && id.len() <= 40 {
        id.to_owned()
    } else {
        hash16(id)
    }
}

/// A Tela de detalhe de uma ocorrência, `ocorrencia-<id>`, sem nada da Rita para mostrar.
#[must_use]
pub fn tela_ocorrencia(l: &LinhaDoHub, hoje: Data, c: Carimbo) -> Value {
    tela_ocorrencia_com(l, &PainelDaRita::default(), hoje, c)
}

/// A Tela de detalhe de uma ocorrência, `ocorrencia-<id>`, com o campo de ordem (a Rita recebe a
/// ocorrência) e o item que abre a Tela de propostas, se há algo.
#[must_use]
pub fn tela_ocorrencia_com(l: &LinhaDoHub, painel: &PainelDaRita, hoje: Data, c: Carimbo) -> Value {
    let secao = secao_de(l, hoje);
    let band = match secao {
        Secao::Atraso | Secao::Anteriores => "critical",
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
    let mut metrica = json!({
        "type": "metric", "id": "falta", "label": "Falta pagar",
        "value": reais(l.falta), "unit": "R$", "band": band,
    });
    if let Some(p) = l.previsto.filter(|p| *p > 0) {
        metrica["max"] = json!(reais(p));
    }
    let mut componentes = vec![
        json!({"type": "text", "id": "resumo", "text": resumo}),
        metrica,
        json!({
            "type": "text", "id": "situacao", "style": "caption",
            "text": format!(
                "{} · informado {} · conciliado {}",
                rotulo_do_estado(l.estado), brl(l.informado), brl(l.conciliado)
            ),
        }),
    ];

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
    componentes.push(campo_de_ordem(Some(&l.id)));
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
    tela.insert("screenId".into(), json!(id_da_tela_da_ocorrencia(&l.id)));
    tela.insert("components".into(), Value::Array(componentes));
    Value::Object(tela)
}

/// A Tela que ocupa o lugar de um detalhe que saiu do ciclo (o Gateway não apaga Telas): sem ação
/// nenhuma, para o celular não oferecer o que o plano já não reconhece.
#[must_use]
pub fn tela_encerrada(tela_id: &str, c: Carimbo) -> Value {
    let mut tela = cabecalho("Fora do ciclo", c);
    tela.insert("screenId".into(), json!(tela_id));
    tela.insert(
        "components".into(),
        json!([
            {"type": "text", "id": "aviso", "text": "Esta ocorrência saiu do ciclo ou já foi resolvida. Volte para a lista."},
            {"type": "text", "id": ID_DO_RODAPE, "style": "caption", "text": format!("lida às {}", hora_minuto(c.agora_ms))},
        ]),
    );
    Value::Object(tela)
}

/// A Tela inicial e as de detalhe do que a visão mostra, na ordem de publicação (detalhes antes,
/// inicial por último: quem toca num item nunca cai numa Tela que ainda não existe). Sem nada da
/// Rita e sem a Tela de propostas: o `telas_do_hub` faz o conjunto completo.
#[must_use]
pub fn telas_do_ciclo(v: &VisaoDoCiclo, hoje: Data, c: Carimbo) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    for (_, l) in classificadas(v, hoje).into_iter().take(MAXIMO_DE_DETALHES) {
        out.push((id_da_tela_da_ocorrencia(&l.id), tela_ocorrencia(l, hoje, c)));
    }
    out.push((TELA_INICIAL.to_owned(), tela_falta_pagar(v, hoje, c)));
    out
}

/// Todas as Telas do SBF: os detalhes, a Tela de propostas e a inicial por último (quem toca num
/// item nunca cai numa Tela que ainda não existe).
#[must_use]
pub fn telas_do_hub(
    v: &VisaoDoCiclo,
    painel: &PainelDaRita,
    hoje: Data,
    c: Carimbo,
) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    for (_, l) in classificadas(v, hoje).into_iter().take(MAXIMO_DE_DETALHES) {
        out.push((
            id_da_tela_da_ocorrencia(&l.id),
            tela_ocorrencia_com(l, painel, hoje, c),
        ));
    }
    out.push((TELA_PROPOSTAS.to_owned(), tela_propostas(painel, c)));
    out.push((
        TELA_INICIAL.to_owned(),
        tela_falta_pagar_com(v, painel, hoje, c),
    ));
    out
}

/// Um texto da Rita ou do plano: sempre mascarado e cortado.
fn texto_seguro(t: &str, max: usize) -> String {
    cortar(&mascarar_texto(t), max)
}

fn texto_do_componente(id: &str, texto: &str, estilo: Option<&str>) -> Value {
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
    use crate::falso::linha_de_teste;

    fn d(t: &str) -> Data {
        Data::de_iso(t).expect("data")
    }

    const C: Carimbo = Carimbo {
        versao: 1_000,
        // 2026-12-01T15:30:00Z = 12:30 em São Paulo.
        agora_ms: 1_796_139_000_000,
    };

    fn visao(linhas: Vec<LinhaDoHub>, antes: Vec<LinhaDoHub>) -> VisaoDoCiclo {
        VisaoDoCiclo {
            inicio: d("2026-11-20"),
            fim: d("2026-12-19"),
            linhas,
            atrasadas_de_antes: antes,
        }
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

    fn secao<'a>(tela: &'a Value, id: &str) -> Option<&'a Value> {
        tela["components"]
            .as_array()?
            .iter()
            .find(|c| c["type"] == "section" && c["id"] == id)
    }

    #[test]
    fn home_titulo_total_e_caption() {
        let hoje = d("2026-12-01");
        let mut atrasada = linha_de_teste("a1", "Luz", d("2026-11-25"), 12_000);
        atrasada.estado = EstadoDaLinha::EmAtraso;
        let vence_hoje = linha_de_teste("h1", "Internet", hoje, 8_000);
        let proxima = linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100_000);
        let v = visao(vec![atrasada, vence_hoje, proxima], vec![]);
        let tela = tela_falta_pagar(&v, hoje, C);

        assert_eq!(tela["screenId"], "falta-pagar");
        assert_eq!(tela["version"], 1_000);
        assert_eq!(
            texto_de(&tela, "titulo").unwrap(),
            "Falta pagar · ciclo 20/11 a 19/12"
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
        assert_eq!(texto_de(&tela, ID_DO_RODAPE).unwrap(), "lida às 12:30");
        // O campo de ordem, com ditado e durável (F2).
        let ordem = &tela["components"][3];
        assert_eq!(ordem["type"], "search");
        assert_eq!(ordem["actionId"], "ordem");
        assert_eq!(ordem["placeholder"], "Diga o que pagou ou pergunte");
        assert_eq!(ordem["dictation"], true);
        assert_eq!(ordem["durable"], true);
        assert!(ordem.get("params").is_none());
    }

    #[test]
    fn band_attention_so_com_vencimento_hoje_e_ok_sem_nada() {
        let hoje = d("2026-12-01");
        let v = visao(vec![linha_de_teste("h1", "Internet", hoje, 8_000)], vec![]);
        assert_eq!(
            tela_falta_pagar(&v, hoje, C)["components"][1]["band"],
            "attention"
        );
        let v = visao(
            vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)],
            vec![],
        );
        assert_eq!(tela_falta_pagar(&v, hoje, C)["components"][1]["band"], "ok");
    }

    #[test]
    fn secoes_na_ordem_com_itens_que_apontam_para_o_detalhe() {
        let hoje = d("2026-12-01");
        let mut antes = linha_de_teste("antiga", "IPTU", d("2026-10-15"), 30_000);
        antes.estado = EstadoDaLinha::EmAtraso;
        let mut atraso = linha_de_teste("a1", "Luz", d("2026-11-25"), 12_000);
        atraso.estado = EstadoDaLinha::EmAtraso;
        let mut paga = linha_de_teste("g1", "Gás", d("2026-11-28"), 9_000);
        paga.informado = 9_000;
        paga.falta = 0;
        paga.a_conferir = 9_000;
        paga.estado = EstadoDaLinha::PagoInformado;
        let v = visao(
            vec![
                atraso,
                linha_de_teste("h1", "Internet", hoje, 8_000),
                linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100_000),
                paga,
            ],
            vec![antes],
        );
        let tela = tela_falta_pagar(&v, hoje, C);
        let ids: Vec<&str> = tela["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["type"] == "section")
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["anteriores", "atraso", "hoje", "proximas", "pagas"]);

        let anteriores = secao(&tela, "anteriores").unwrap();
        assert_eq!(anteriores["title"], "Em atraso de ciclos anteriores");
        assert_eq!(
            anteriores["children"][1]["text"],
            "Subtotal em atraso: R$ 300,00"
        );
        let item = &anteriores["children"][0]["items"][0];
        assert_eq!(item["id"], "antiga");
        assert_eq!(item["screenId"], "ocorrencia-antiga");
        assert_eq!(item["status"], "critical");
        assert_eq!(
            item["subtitle"],
            "vence 15/10 · previsto R$ 300,00 · falta R$ 300,00"
        );

        let hoje_item = &secao(&tela, "hoje").unwrap()["children"][0]["items"][0];
        assert_eq!(hoje_item["status"], "attention");
        let proxima = &secao(&tela, "proximas").unwrap()["children"][0]["items"][0];
        assert_eq!(proxima["status"], "neutral");
        let paga = &secao(&tela, "pagas").unwrap()["children"][0]["items"][0];
        assert_eq!(paga["status"], "ok");
        assert_eq!(
            paga["subtitle"],
            "vence 28/11 · previsto R$ 90,00 · pago · a conferir"
        );
        // Totais: o atraso soma as de antes e as do ciclo; o a conferir vem das linhas.
        assert_eq!(
            texto_de(&tela, "apoio").unwrap(),
            "R$ 420,00 em atraso · R$ 80,00 vencem hoje · R$ 90,00 informados, a conferir"
        );
    }

    #[test]
    fn ocorrencias_homonimas_ficam_separadas_pelo_id() {
        let hoje = d("2026-12-01");
        let v = visao(
            vec![
                linha_de_teste("oc-1", "Diarista", d("2026-12-04"), 15_000),
                linha_de_teste("oc-2", "Diarista", d("2026-12-11"), 15_000),
            ],
            vec![],
        );
        let tela = tela_falta_pagar(&v, hoje, C);
        let itens = secao(&tela, "proximas").unwrap()["children"][0]["items"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(itens.len(), 2);
        assert_eq!(itens[0]["screenId"], "ocorrencia-oc-1");
        assert_eq!(itens[1]["screenId"], "ocorrencia-oc-2");
        assert_ne!(itens[0]["subtitle"], itens[1]["subtitle"]);
    }

    #[test]
    fn ciclo_sem_ocorrencias_diz_nada_a_pagar() {
        let tela = tela_falta_pagar(&visao(vec![], vec![]), d("2026-12-01"), C);
        assert_eq!(
            texto_de(&tela, "vazio").unwrap(),
            "Nenhum compromisso em aberto no ciclo"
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
        let tela = tela_falta_pagar(&visao(vec![l], vec![]), d("2026-12-01"), C);
        assert_eq!(tela["components"][1]["label"], "Falta pagar (estimativa)");
        let item = &secao(&tela, "proximas").unwrap()["children"][0]["items"][0];
        assert!(
            item["subtitle"]
                .as_str()
                .unwrap()
                .contains("valor a confirmar")
        );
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
        let tela = tela_falta_pagar(
            &visao(vec![paga.clone(), aberta], vec![]),
            d("2026-12-01"),
            C,
        );
        assert_eq!(tela["components"][1]["label"], "Falta pagar");
        // Em aberto (falta > 0) e só estimada: o total é estimativa.
        let mut estimada = linha_de_teste("e1", "Luz", d("2026-12-12"), 20_000);
        estimada.sem_valor_confirmado = true;
        let tela = tela_falta_pagar(&visao(vec![paga, estimada], vec![]), d("2026-12-01"), C);
        assert_eq!(tela["components"][1]["label"], "Falta pagar (estimativa)");
    }

    #[test]
    fn lista_passando_de_cem_vira_mais_n() {
        let linhas: Vec<LinhaDoHub> = (0..130)
            .map(|i| linha_de_teste(&format!("o{i}"), "Conta", d("2026-12-10"), 100))
            .collect();
        let tela = tela_falta_pagar(&visao(linhas, vec![]), d("2026-12-01"), C);
        let itens = secao(&tela, "proximas").unwrap()["children"][0]["items"]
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
        assert_eq!(tela["screenId"], "ocorrencia-oc9");
        assert_eq!(tela["title"], "Diarista");
        let forms = componentes_de(&tela, "form");
        assert_eq!(forms.len(), 1);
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
        assert_eq!(componentes_de(&tela, "form").len(), 1);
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
    fn ids_fora_do_padrao_do_sdk_viram_hash() {
        assert_eq!(id_da_tela_da_ocorrencia("abc-12"), "ocorrencia-abc-12");
        let t = id_da_tela_da_ocorrencia("Oc_Maiuscula");
        assert!(t.starts_with("ocorrencia-") && t.len() == 11 + 16, "{t}");
        assert_eq!(id_de_componente("a b"), format!("x{}", hash16("a b")));
        assert_eq!(id_de_componente("ok_1"), "ok_1");
    }

    #[test]
    fn chave_ignora_versao_hora_e_rodape() {
        let hoje = d("2026-12-01");
        let v = visao(
            vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)],
            vec![],
        );
        let a = tela_falta_pagar(&v, hoje, C);
        let b = tela_falta_pagar(
            &v,
            hoje,
            Carimbo {
                versao: 5,
                agora_ms: C.agora_ms + 600_000,
            },
        );
        assert_ne!(a, b);
        assert_eq!(chave_de_conteudo(&a), chave_de_conteudo(&b));
        let v2 = visao(
            vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 200)],
            vec![],
        );
        assert_ne!(
            chave_de_conteudo(&a),
            chave_de_conteudo(&tela_falta_pagar(&v2, hoje, C))
        );
    }

    #[test]
    fn telas_do_ciclo_publicam_detalhes_antes_da_inicial() {
        let v = visao(
            vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)],
            vec![],
        );
        let telas = telas_do_ciclo(&v, d("2026-12-01"), C);
        let ids: Vec<&str> = telas.iter().map(|(i, _)| i.as_str()).collect();
        assert_eq!(ids, ["ocorrencia-p1", "falta-pagar"]);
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
        let v = visao(vec![l], vec![]);
        for (_, tela) in telas_do_ciclo(&v, hoje, C) {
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
        let v = visao(linhas, vec![]);
        let proibidos = [
            r"\d{9,}",
            r"\d{5}-?\d{4}",
            r"@",
            r"(?i)[0-9a-f]{8}-[0-9a-f]{4}",
            r"\b[ED][A-Za-z0-9]{31,32}\b",
            r"\d{3}\.\d{3}",
            r"\d{2}\.\d{3}\.",
        ];
        for (_, tela) in telas_do_ciclo(&v, hoje, C) {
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
        assert_eq!(
            tela["screenId"],
            id_da_tela_da_ocorrencia("oc1234567890123")
        );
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
        assert_eq!(buscas[0]["params"], json!({"ocorrencia": "oc1"}));
    }

    #[test]
    fn o_item_da_rita_so_aparece_quando_ha_algo_e_abre_a_tela_de_propostas() {
        let hoje = d("2026-12-01");
        let v = visao(
            vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)],
            vec![],
        );
        let sem = tela_falta_pagar_com(&v, &PainelDaRita::default(), hoje, C);
        assert!(!sem.to_string().contains("\"screenId\":\"propostas\""));
        let com = tela_falta_pagar_com(&v, &painel_cheio(), hoje, C);
        let secao_rita = secao(&com, "rita").unwrap();
        let item = &secao_rita["children"][0]["items"][0];
        assert_eq!(item["screenId"], "propostas");
        assert_eq!(item["title"], "2 propostas e 1 pergunta da Rita");
        let mut um = painel_cheio();
        um.propostas.truncate(1);
        um.perguntas.clear();
        let com_um = tela_falta_pagar_com(&v, &um, hoje, C);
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
        let t = tela_falta_pagar_com(&v, &so_ordens, hoje, C);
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
        let v = visao(
            vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)],
            vec![],
        );
        for (_, tela) in telas_do_hub(&v, &painel, d("2026-12-01"), C) {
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
        let inicial = tela_falta_pagar_com(&visao(vec![], vec![]), &painel, d("2026-12-01"), C);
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

    #[test]
    fn telas_do_hub_publicam_detalhes_propostas_e_a_inicial_por_ultimo() {
        let v = visao(
            vec![linha_de_teste("p1", "Aluguel", d("2026-12-10"), 100)],
            vec![],
        );
        let telas = telas_do_hub(&v, &PainelDaRita::default(), d("2026-12-01"), C);
        let ids: Vec<&str> = telas.iter().map(|(i, _)| i.as_str()).collect();
        assert_eq!(ids, ["ocorrencia-p1", "propostas", "falta-pagar"]);
    }
}
