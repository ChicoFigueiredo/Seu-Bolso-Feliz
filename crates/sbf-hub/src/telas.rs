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
use crate::plano::{EstadoDaLinha, LinhaDoHub, PagamentoDoHub, ProvaDoHub, VisaoDoCiclo};
use crate::privacidade::mascarar_texto;

/// O `screenId` da Tela inicial.
pub const TELA_INICIAL: &str = "falta-pagar";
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
    /// Alguma linha sem valor confirmado: o total é estimativa.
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
        t.estimativa |= l.sem_valor_confirmado;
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

/// A Tela inicial, `falta-pagar`.
#[must_use]
pub fn tela_falta_pagar(v: &VisaoDoCiclo, hoje: Data, c: Carimbo) -> Value {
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
    ];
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
        componentes.push(json!({"type": "text", "id": "vazio", "text": "Nada a pagar no ciclo"}));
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

/// A Tela de detalhe de uma ocorrência, `ocorrencia-<id>`.
#[must_use]
pub fn tela_ocorrencia(l: &LinhaDoHub, hoje: Data, c: Carimbo) -> Value {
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
/// inicial por último: quem toca num item nunca cai numa Tela que ainda não existe).
#[must_use]
pub fn telas_do_ciclo(v: &VisaoDoCiclo, hoje: Data, c: Carimbo) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    for (_, l) in classificadas(v, hoje).into_iter().take(MAXIMO_DE_DETALHES) {
        out.push((id_da_tela_da_ocorrencia(&l.id), tela_ocorrencia(l, hoje, c)));
    }
    out.push((TELA_INICIAL.to_owned(), tela_falta_pagar(v, hoje, c)));
    out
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
        // Sem a ordem (search) nesta fatia.
        assert!(!tela.to_string().contains("\"search\""));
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
        assert_eq!(texto_de(&tela, "vazio").unwrap(), "Nada a pagar no ciclo");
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
            r"\b[ED][A-Za-z0-9]{31}\b",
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
            r"\b[ED][A-Za-z0-9]{31}\b",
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
}
