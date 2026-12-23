//! As Telas do "Decidir" no Hub (spec 19 §5 e §7): a lista `decidir`, uma Tela por pergunta
//! (o `screenId` é o id da pergunta) e a Tela do que já foi respondido, com "Desfazer". Funções
//! puras, como as de [`crate::telas`].
//!
//! Do achado só aparecem data, valor e favorecido (mascarado): nada de saldo, CPF, CNPJ, texto
//! ou nome de documento, nem id de movimento.

use serde_json::{Value, json};

use sbf_livro::{Ciclo, DiaDeCorte};

use crate::despacho::{ACAO_DECIDIR, ACAO_DESFAZER_DECISAO};
use crate::formato::{brl, cortar, dia_mes, hora_minuto};
use crate::plano::{AchadoDoHub, DecisaoDoHub, DecisoesDoHub, MotivoDaDecisao, RespondidaDoHub};
use crate::telas::{
    Carimbo, ID_DO_RODAPE, cabecalho, hash16, id_da_tela_da_ocorrencia, texto_do_componente,
    texto_seguro,
};

/// O `screenId` da lista de perguntas.
pub const TELA_DECIDIR: &str = "decidir";
/// Quantas perguntas a ponte publica de uma vez (o resto aparece depois de decidir).
pub const MAXIMO_DE_DECISOES: usize = 30;
/// Quantos candidatos de uma pergunta ganham botão.
const MAXIMO_DE_ACHADOS: usize = 8;

const NO_COMPUTADOR: &str = "Para ajustar ou ver mais, resolva no computador.";

/// O `screenId` de uma pergunta é o próprio id dela, se o contrato o aceita.
#[must_use]
pub fn id_da_tela_da_pergunta(pergunta: &str) -> String {
    let serve = pergunta.len() <= 64
        && pergunta.starts_with("perg-")
        && pergunta
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if serve {
        pergunta.to_owned()
    } else {
        format!("perg-{}", hash16(pergunta))
    }
}

fn nome(q: &DecisaoDoHub) -> String {
    q.compromisso
        .as_deref()
        .map_or_else(|| "Documento".to_owned(), |n| texto_seguro(n, 40))
}

/// A pergunta em linguagem de gente.
#[must_use]
pub fn titulo(q: &DecisaoDoHub) -> String {
    let n = nome(q);
    let t = match q.motivo {
        MotivoDaDecisao::Empate => format!("{n}: qual destes é o pagamento?"),
        MotivoDaDecisao::ForaDaFaixa => {
            let valor = q.achados.first().and_then(|a| a.valor);
            match (valor, q.previsto) {
                (Some(v), Some(p)) if v > p => format!("{n} veio mais caro. É isso mesmo?"),
                (Some(v), Some(p)) if v < p => format!("{n} veio mais barato. É isso mesmo?"),
                _ => format!("{n}: o valor saiu do esperado. É isso mesmo?"),
            }
        }
        MotivoDaDecisao::Divergencia => format!("{n}: o banco e o informado não batem"),
        MotivoDaDecisao::SemDono => "Chegou um documento sem dono. O que é?".to_owned(),
        MotivoDaDecisao::Rascunho => format!("{n}: posso procurar o pagamento?"),
    };
    cortar(&t, 80)
}

fn data_e_valor(a: &AchadoDoHub) -> String {
    let mut partes = Vec::new();
    if let Some(d) = a.data {
        partes.push(dia_mes(d));
    }
    if let Some(v) = a.valor {
        partes.push(brl(v));
    }
    partes.join(" · ")
}

fn quem(a: &AchadoDoHub) -> String {
    a.quem
        .as_deref()
        .map_or_else(|| "sem favorecido".to_owned(), |q| texto_seguro(q, 80))
}

fn resumo_do_achado(a: &AchadoDoHub) -> String {
    let origem = if a.documento { "documento" } else { "banco" };
    let dv = data_e_valor(a);
    if dv.is_empty() {
        cortar(&format!("{origem} · {}", quem(a)), 200)
    } else {
        cortar(&format!("{origem} · {dv} · {}", quem(a)), 200)
    }
}

fn rodape(c: Carimbo) -> Value {
    json!({
        "type": "text", "id": ID_DO_RODAPE, "style": "caption",
        "text": format!("lida às {}", hora_minuto(c.agora_ms)),
    })
}

fn tela(id: &str, titulo: &str, mut componentes: Vec<Value>, c: Carimbo) -> Value {
    componentes.push(rodape(c));
    let mut t = cabecalho(titulo, c);
    t.insert("screenId".into(), json!(id));
    t.insert("components".into(), Value::Array(componentes));
    Value::Object(t)
}

fn botao(id: &str, rotulo: &str, estilo: &str, pergunta: &str, resposta: &str) -> Value {
    json!({
        "type": "action", "id": id, "actionId": ACAO_DECIDIR,
        "label": cortar(rotulo, 40), "style": estilo, "durable": true,
        "params": {"pergunta": pergunta, "resposta": resposta},
    })
}

fn botao_de_achado(i: usize, rotulo: &str, estilo: &str, q: &str, r: &str, chave: &str) -> Value {
    let mut b = botao(&format!("{r}-{i}"), rotulo, estilo, q, r);
    b["params"]["achado"] = json!(chave);
    b
}

fn confirmando(mut b: Value, frase: &str) -> Value {
    b["confirm"] = json!(cortar(frase, 200));
    b
}

fn formulario(id: &str, envio: &str, pergunta: &str, resposta: &str, campos: Vec<Value>) -> Value {
    json!({
        "type": "form", "id": id, "actionId": ACAO_DECIDIR, "submitLabel": envio,
        "durable": true,
        "params": {"pergunta": pergunta, "resposta": resposta},
        "fields": campos,
    })
}

/// Os formulários e botões do Sem dono.
fn sem_dono(q: &DecisaoDoHub, componentes: &mut Vec<Value>) {
    let doc = q.achados.first();
    if q.grupos.is_empty() {
        componentes.push(texto_do_componente(
            "sem-grupo",
            "Para criar um compromisso, resolva no computador.",
            Some("caption"),
        ));
    } else {
        let mut campo_nome = json!({
            "name": "nome", "label": "Nome", "kind": "text", "maxLength": 80,
        });
        if let Some(n) = doc.and_then(|a| a.quem.as_deref()) {
            campo_nome["initial"] = json!(texto_seguro(n, 80));
        }
        let opcoes: Vec<Value> = q
            .grupos
            .iter()
            .take(20)
            .map(|g| json!({"value": hash16(g), "label": texto_seguro(g, 80)}))
            .collect();
        let campo_grupo = json!({
            "name": "grupo", "label": "Grupo", "kind": "choice", "options": opcoes,
        });
        componentes.push(json!({
            "type": "section", "id": "unico", "title": "Compromisso novo, uma vez só",
            "collapsed": true,
            "children": [formulario(
                "f-unico", "Criar uma vez só", &q.id, "novo_unico",
                vec![campo_nome.clone(), campo_grupo.clone()],
            )],
        }));
        componentes.push(json!({
            "type": "section", "id": "repete", "title": "Compromisso que se repete",
            "collapsed": true,
            "children": [formulario(
                "f-repete", "Criar e vigiar", &q.id, "novo_repetido",
                vec![campo_nome, campo_grupo, json!({
                    "name": "repete", "label": "Repete", "kind": "choice", "initial": "mensal",
                    "options": [
                        {"value": "mensal", "label": "Todo mês"},
                        {"value": "anual", "label": "Todo ano"},
                    ],
                })],
            )],
        }));
    }
    let opcoes: Vec<Value> = q
        .ligaveis
        .iter()
        .filter(|l| serve_de_opcao(&l.ocorrencia))
        .take(20)
        .map(|l| {
            let valor = l
                .previsto
                .map_or_else(String::new, |v| format!(" · {}", brl(v)));
            json!({
                "value": l.ocorrencia,
                "label": cortar(
                    &format!("{} · {}{valor}", texto_seguro(&l.nome, 50), dia_mes(l.vencimento)),
                    80,
                ),
            })
        })
        .collect();
    if !opcoes.is_empty() {
        componentes.push(json!({
            "type": "section", "id": "ligar", "title": "Ligar a um que já existe",
            "collapsed": true,
            "children": [formulario("f-ligar", "Ligar", &q.id, "ligar_a", vec![json!({
                "name": "ocorrencia", "label": "Compromisso", "kind": "choice", "options": opcoes,
            })])],
        }));
    }
    if q.mais_ligaveis || q.ligaveis.is_empty() {
        componentes.push(texto_do_componente(
            "ligar-no-pc",
            "Outros compromissos: resolva no computador.",
            Some("caption"),
        ));
    }
    componentes.push(confirmando(
        botao("nao-e-meu", "Não é meu", "danger", &q.id, "nao_e_meu"),
        "Este documento não é seu? Ele sai da lista.",
    ));
}

/// Os valores de seletor do contrato: `^[A-Za-z0-9_.:-]{1,64}$`.
fn serve_de_opcao(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// A Tela de uma pergunta: o título, o achado e um botão por resposta.
#[must_use]
pub fn tela_pergunta(q: &DecisaoDoHub, c: Carimbo) -> Value {
    let mut componentes = vec![texto_do_componente("titulo", &titulo(q), Some("title"))];
    if let Some(v) = q.vencimento {
        let previsto = q
            .previsto
            .map_or_else(String::new, |p| format!(" · previsto {}", brl(p)));
        componentes.push(texto_do_componente(
            "esperado",
            &format!("{} vence {}{previsto}", nome(q), dia_mes(v)),
            Some("caption"),
        ));
    }
    if !q.achados.is_empty() {
        let itens: Vec<Value> = q
            .achados
            .iter()
            .take(MAXIMO_DE_ACHADOS)
            .enumerate()
            .map(|(i, a)| {
                json!({
                    "id": format!("achado-{i}"),
                    "title": quem(a),
                    "subtitle": resumo_do_achado(a),
                    "status": "neutral",
                })
            })
            .collect();
        componentes.push(json!({"type": "list", "id": "l-achados", "items": itens}));
    }
    let candidatos = q.achados.iter().take(MAXIMO_DE_ACHADOS).enumerate();
    match q.motivo {
        MotivoDaDecisao::Empate => {
            for (i, a) in candidatos {
                let rotulo = format!("É este: {}", data_e_valor(a));
                componentes.push(botao_de_achado(
                    i, &rotulo, "primary", &q.id, "escolher", &a.chave,
                ));
            }
            componentes.push(botao(
                "nenhum",
                "Nenhum destes",
                "secondary",
                &q.id,
                "nenhum",
            ));
        }
        MotivoDaDecisao::ForaDaFaixa => {
            let um_so = q.achados.len() == 1;
            for (i, a) in candidatos {
                let de = if um_so {
                    String::new()
                } else {
                    format!(": {}", a.data.map(dia_mes).unwrap_or_default())
                };
                componentes.push(botao_de_achado(
                    i,
                    &format!("Sim, só neste mês{de}"),
                    "primary",
                    &q.id,
                    "so_neste_mes",
                    &a.chave,
                ));
                componentes.push(botao_de_achado(
                    i,
                    &format!("Sim, alargue a faixa{de}"),
                    "secondary",
                    &q.id,
                    "alargar",
                    &a.chave,
                ));
            }
            componentes.push(botao("nao-e", "Não é", "danger", &q.id, "nao_e"));
        }
        MotivoDaDecisao::Divergencia => {
            if let Some(v) = q.informado {
                componentes.push(texto_do_componente(
                    "informado",
                    &format!("Você informou {}", brl(v)),
                    None,
                ));
            }
            componentes.push(botao(
                "banco",
                "Vale o banco",
                "primary",
                &q.id,
                "vale_o_banco",
            ));
            componentes.push(botao(
                "informei",
                "Vale o que informei",
                "secondary",
                &q.id,
                "vale_o_informado",
            ));
            if let (Some(o), Some(v)) = (&q.ocorrencia, q.vencimento) {
                let ciclo = Ciclo::da_data(v, DiaDeCorte::PADRAO);
                componentes.push(json!({"type": "list", "id": "l-prova", "items": [{
                    "id": "prova", "title": "Abrir a prova", "status": "neutral",
                    "screenId": id_da_tela_da_ocorrencia(&ciclo, o),
                }]}));
            }
        }
        MotivoDaDecisao::SemDono => sem_dono(q, &mut componentes),
        MotivoDaDecisao::Rascunho => {
            if let Some(p) = &q.procura {
                componentes.push(texto_do_componente(
                    "procura",
                    &format!("Procuraria no banco por {}", texto_seguro(p, 80)),
                    None,
                ));
            }
            if let Some(t) = q.pre_teste {
                componentes.push(texto_do_componente(
                    "pre-teste",
                    &format!(
                        "Nos meses passados: achou {} de {}, {} com dúvida",
                        t.achados, t.meses, t.empates
                    ),
                    Some("caption"),
                ));
            }
            componentes.push(botao("ativar", "Ativar", "primary", &q.id, "ativar"));
            componentes.push(confirmando(
                botao("descartar", "Descartar", "danger", &q.id, "descartar"),
                "Descartar? Este vigia não procura mais.",
            ));
        }
    }
    if q.achados.len() > MAXIMO_DE_ACHADOS || q.motivo == MotivoDaDecisao::Rascunho {
        componentes.push(texto_do_componente("no-pc", NO_COMPUTADOR, Some("caption")));
    }
    tela(
        &id_da_tela_da_pergunta(&q.id),
        "Para decidir",
        componentes,
        c,
    )
}

fn botao_de_desfazer(r: &RespondidaDoHub) -> Value {
    json!({
        "type": "action", "id": format!("desfazer-{}", hash16(&r.alteracao)),
        "actionId": ACAO_DESFAZER_DECISAO, "label": "Desfazer", "style": "danger",
        "durable": true,
        "confirm": texto_seguro(&format!("Desfazer: {}", r.resumo), 200),
        "params": {"alteracao": r.alteracao, "pergunta": r.pergunta},
    })
}

/// A Tela de uma pergunta já respondida pelo celular.
#[must_use]
pub fn tela_respondida(r: &RespondidaDoHub, c: Carimbo) -> Value {
    let componentes = vec![
        texto_do_componente("titulo", "Respondido", Some("title")),
        texto_do_componente("resumo", &texto_seguro(&r.resumo, 300), None),
        botao_de_desfazer(r),
    ];
    tela(
        &id_da_tela_da_pergunta(&r.pergunta),
        "Para decidir",
        componentes,
        c,
    )
}

/// A lista `decidir`: as perguntas abertas e o que se respondeu e ainda se desfaz.
#[must_use]
pub fn tela_decidir(d: &DecisoesDoHub, c: Carimbo) -> Value {
    let mut componentes = Vec::new();
    if d.perguntas.is_empty() {
        componentes.push(texto_do_componente("vazio", "Nada para decidir.", None));
    } else {
        let itens: Vec<Value> = d
            .perguntas
            .iter()
            .take(MAXIMO_DE_DECISOES)
            .enumerate()
            .map(|(i, q)| {
                let mut item = json!({
                    "id": format!("q-{i}"),
                    "title": cortar(&titulo(q), 120),
                    "status": "attention",
                    "screenId": id_da_tela_da_pergunta(&q.id),
                });
                if let Some(a) = q.achados.first() {
                    item["subtitle"] = json!(resumo_do_achado(a));
                }
                item
            })
            .collect();
        componentes.push(json!({"type": "list", "id": "l-decidir", "items": itens}));
        if d.perguntas.len() > MAXIMO_DE_DECISOES {
            componentes.push(texto_do_componente(
                "mais",
                &format!(
                    "mais {} depois de decidir estas",
                    d.perguntas.len() - MAXIMO_DE_DECISOES
                ),
                Some("caption"),
            ));
        }
    }
    if !d.respondidas.is_empty() {
        let mut filhos = Vec::new();
        for r in &d.respondidas {
            filhos.push(texto_do_componente(
                &format!("r-{}", hash16(&r.alteracao)),
                &texto_seguro(&r.resumo, 300),
                None,
            ));
            filhos.push(botao_de_desfazer(r));
        }
        componentes.push(json!({
            "type": "section", "id": "respondidas", "title": "Respondidas",
            "collapsed": !d.perguntas.is_empty(), "children": filhos,
        }));
    }
    tela(TELA_DECIDIR, "Para decidir", componentes, c)
}

/// Todas as Telas do Decidir, na ordem de publicar: as das perguntas, as das respondidas e a
/// lista por último. Sem nada, não há Tela nenhuma.
#[must_use]
pub fn telas_das_decisoes(d: &DecisoesDoHub, c: Carimbo) -> Vec<(String, Value)> {
    if d.perguntas.is_empty() && d.respondidas.is_empty() {
        return Vec::new();
    }
    let mut saida: Vec<(String, Value)> = d
        .perguntas
        .iter()
        .take(MAXIMO_DE_DECISOES)
        .map(|q| (id_da_tela_da_pergunta(&q.id), tela_pergunta(q, c)))
        .collect();
    saida.extend(
        d.respondidas
            .iter()
            .map(|r| (id_da_tela_da_pergunta(&r.pergunta), tela_respondida(r, c))),
    );
    saida.push((TELA_DECIDIR.to_owned(), tela_decidir(d, c)));
    saida
}
