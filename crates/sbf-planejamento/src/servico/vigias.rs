//! Os vigias no serviço (spec 19 §3): junta o que o banco, o extrato, os documentos e as
//! coletas sabem, roda o motor puro ([`crate::vigia`]) e grava o que ele decidiu, uma ação de
//! cada vez, com autor `Regra { "vigia:<id>" }`.
//!
//! Nenhum valor, nome, documento ou conta vai a log.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};

use super::{PlanejamentoSqlite, ativos, candidatas, ordenar};
use crate::banco::{self, Dados, carregar_dados, de_json, json, rfc3339};
use crate::escrita::{FaixaAlargada, aplicar_na};
use crate::modelo::calculados_de;
use crate::projecao::projetar_competencias_seguindo;
use crate::vigia::{aberta_para_o_banco, padrao_do_documento, pares_de_iof};
use crate::{
    Acao, Achado, Alteracao, AlvoDoDocumento, Autor, Centavos, Ciclo, Competencia, Conciliacao,
    Data, DiaDeCorte, DocumentoAchado, EntradaDaRodada, ErroDoPlanejamento, EstadoDoVigia, Excecao,
    Faixa, FeitoPeloVigia, Filtro, IdOcorrencia, Luzes, Motivo, Natureza, NovoRecorrente,
    Ocorrencia, OrigemDoPagamento, Paga, Pergunta, Periodo, Planejamento as _, PreTeste, Procura,
    Quem, Recibo, Recusa, Resposta, Resultado, ResumoDaRodada, TipoDeDocumento, Vigia,
    VigiasDoCompromisso, Vinculo, avaliar, luzes_da_ocorrencia, pre_testar, rascunhos_do_historico,
    vigentes,
};

/// Sem início do acompanhamento, os vigias olham só os últimos dois meses.
const DIAS_SEM_INICIO: i64 = 62;
/// Quantos dias de extrato servem ao pré-teste e aos rascunhos.
const DIAS_DO_HISTORICO: i64 = 400;
/// Até quantos meses para trás se projetam ocorrências para os vigias.
const MESES_MAXIMOS: i32 = 36;
/// O autor das propostas de rascunho.
const REGRA_DE_PROPOR: &str = "vigia:propor";

fn autor_do_vigia(id: &str) -> Autor {
    Autor::Regra {
        regra: format!("vigia:{id}"),
    }
}

/// O tipo de documento do planejamento para o tipo que o padrão reconheceu.
fn tipo_do_documento(d: &DocumentoAchado) -> TipoDeDocumento {
    match d.tipo.as_str() {
        "contracheque" => TipoDeDocumento::Contracheque,
        "boleto" => TipoDeDocumento::Boleto,
        "fatura" | "conta" => TipoDeDocumento::Fatura,
        "comprovante" => TipoDeDocumento::Comprovante,
        "contrato" => TipoDeDocumento::Contrato,
        "nota_fiscal" => TipoDeDocumento::NotaFiscal,
        _ if d.comprova_pagamento => TipoDeDocumento::Comprovante,
        _ => TipoDeDocumento::Outro,
    }
}

/// As ocorrências de um compromisso nas competências pedidas, com o início dado.
fn projetar(
    s: &PlanejamentoSqlite,
    dados: &Dados,
    rec: &crate::Recorrente,
    de: Competencia,
    ate: Competencia,
    hoje: Data,
    inicio: Data,
) -> Vec<Ocorrencia> {
    let excecoes = dados.excecoes_de(&rec.id);
    let competencias = candidatas(de, ate.max(de), excecoes);
    let calculados = calculados_de(
        &s.calculadora,
        dados.ligacao_de(&rec.id),
        excecoes,
        competencias.iter().copied(),
    );
    projetar_competencias_seguindo(
        rec,
        excecoes,
        dados.conciliacoes_de(&rec.id),
        competencias,
        hoje,
        Some(inicio),
        dados.apoio_de(&rec.id, &calculados),
    )
}

/// Os pagamentos que o banco já provou, por compromisso.
fn historico_pago(s: &PlanejamentoSqlite, dados: &Dados, hoje: Data, inicio: Data) -> Vec<Paga> {
    let mut saida = Vec::new();
    for rec in ativos(dados) {
        let conciliacoes: Vec<&Conciliacao> = dados
            .conciliacoes_de(&rec.id)
            .iter()
            .filter(|c| c.confirmada && !c.movimento.starts_with("contracheque:"))
            .collect();
        let Some(menor) = conciliacoes.iter().map(|c| c.ocorrencia.competencia).min() else {
            continue;
        };
        let Some(maior) = conciliacoes.iter().map(|c| c.ocorrencia.competencia).max() else {
            continue;
        };
        let vencimentos: HashMap<IdOcorrencia, Data> =
            projetar(s, dados, rec, menor, maior, hoje, inicio)
                .into_iter()
                .map(|o| (o.id, o.vencimento))
                .collect();
        saida.extend(conciliacoes.into_iter().filter_map(|c| {
            Some(Paga {
                ocorrencia: c.ocorrencia.clone(),
                vencimento: *vencimentos.get(&c.ocorrencia)?,
                movimento: c.movimento.clone(),
                valor: c.valor,
                data: c.data,
            })
        }));
    }
    saida
}

/// Os documentos ligados (vivos) e o que o usuário desfez ou recusou (regra 10).
fn ligados_e_recusados(c: &Connection) -> Resultado<(Vec<Vinculo>, Vec<Recusa>, HashSet<String>)> {
    let ocorrencia = |t: Option<String>| t.as_deref().and_then(IdOcorrencia::de_texto);
    let mut vinculados = Vec::new();
    let mut recusas = Vec::new();
    let mut st = c.prepare(
        "SELECT d.recorrente_id, d.ocorrencia, d.sha256, d.tipo, d.desvinculado
         FROM documentos_vinculados d JOIN recorrentes r ON r.id = d.recorrente_id
         WHERE r.excluido IS NULL",
    )?;
    let linhas = st
        .query_map([], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, Option<String>>(1)?,
                l.get::<_, String>(2)?,
                l.get::<_, String>(3)?,
                l.get::<_, bool>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (recorrente, oc, sha256, tipo, desvinculado) in linhas {
        if desvinculado {
            recusas.push(Recusa {
                recorrente,
                ocorrencia: ocorrencia(oc),
                achado: sha256,
            });
            continue;
        }
        vinculados.push(Vinculo {
            recorrente,
            ocorrencia: ocorrencia(oc),
            sha256,
            comprova: matches!(
                de_json::<TipoDeDocumento>(&tipo)?,
                TipoDeDocumento::Comprovante | TipoDeDocumento::Contracheque
            ),
        });
    }
    let mut st = c.prepare(
        "SELECT recorrente_id, ocorrencia, movimento FROM conciliacoes
         WHERE desfeita = 1 AND sem_automatico = 1
         UNION ALL
         SELECT recorrente_id, ocorrencia, achado FROM vigia_recusas
         WHERE desfeita = 0 AND achado <> '' AND recorrente_id IS NOT NULL",
    )?;
    let linhas = st
        .query_map([], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, Option<String>>(1)?,
                l.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    recusas.extend(linhas.into_iter().map(|(recorrente, oc, achado)| Recusa {
        recorrente,
        ocorrencia: ocorrencia(oc),
        achado,
    }));
    let mut st = c.prepare(
        "SELECT DISTINCT pergunta FROM vigia_recusas WHERE desfeita = 0 AND achado = ''",
    )?;
    let respondidas = st
        .query_map([], |l| l.get(0))?
        .collect::<Result<HashSet<String>, _>>()?;
    Ok((vinculados, recusas, respondidas))
}

/// Os pares (ocorrência, movimento ou documento) que o usuário recusou aos vigias.
pub(super) fn recusados(c: &Connection) -> Resultado<HashSet<(IdOcorrencia, String)>> {
    let mut st = c.prepare(
        "SELECT ocorrencia, achado FROM vigia_recusas
         WHERE desfeita = 0 AND achado <> '' AND ocorrencia IS NOT NULL",
    )?;
    let linhas = st
        .query_map([], |l| Ok((l.get::<_, String>(0)?, l.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(linhas
        .into_iter()
        .filter_map(|(o, achado)| Some((IdOcorrencia::de_texto(&o)?, achado)))
        .collect())
}

/// Tudo o que uma rodada olha, do jeito que está agora.
fn montar(s: &PlanejamentoSqlite, hoje: Data) -> Resultado<EntradaDaRodada> {
    let c = s.banco.conexao();
    let dados = carregar_dados(c)?;
    let inicio = dados
        .inicio
        .unwrap_or_else(|| hoje.somar_dias(-DIAS_SEM_INICIO));
    let vigias = banco::ler_vigias(c, None)?;
    let vigiados: HashSet<&str> = vigias
        .iter()
        .filter(|v| !v.vigias.is_empty())
        .map(|v| v.recorrente.as_str())
        .collect();
    let de = Competencia::de_data(inicio)
        .somar_meses(-13)
        .max(Competencia::de_data(hoje).somar_meses(-MESES_MAXIMOS));
    let ate = Competencia::de_data(hoje).seguinte();
    let ocorrencias: Vec<Ocorrencia> = ativos(&dados)
        .filter(|r| vigiados.contains(r.id.as_str()))
        .flat_map(|r| projetar(s, &dados, r, de, ate, hoje, inicio))
        .collect();
    let historico = historico_pago(s, &dados, hoje, inicio);
    let (vinculados, recusas, respondidas) = ligados_e_recusados(c)?;
    let movimentos = s
        .movimentos
        .movimentos(inicio.min(hoje.somar_dias(-DIAS_DO_HISTORICO)), hoje);
    let documentos = s
        .documentos
        .as_ref()
        .map_or_else(Vec::new, |f| f.documentos(inicio));
    let ciclo = Ciclo::da_data(hoje, DiaDeCorte::PADRAO);
    Ok(EntradaDaRodada {
        hoje,
        inicio: Some(inicio),
        ocorrencias,
        vigias,
        movimentos,
        documentos,
        conciliacoes: dados.conciliacoes.into_values().flatten().collect(),
        vinculados,
        recusas,
        respondidas,
        historico,
        ciclo: (ciclo.inicio, ciclo.fim),
    })
}

fn ocorrencia_de<'a>(e: &'a EntradaDaRodada, id: &IdOcorrencia) -> Option<&'a Ocorrencia> {
    e.ocorrencias.iter().find(|o| o.id == *id)
}

/// O confirmado da ocorrência na hora em que a rodada foi montada.
fn ja_conciliado(e: &EntradaDaRodada, id: &IdOcorrencia) -> i64 {
    e.conciliacoes
        .iter()
        .filter(|c| c.confirmada && c.ocorrencia == *id)
        .map(|c| c.valor.0.abs())
        .sum()
}

/// Conciliações de uma ocorrência, numa transação só: grava cada uma, tira as sugestões que
/// sobraram e, quando a ocorrência fecha com outro valor, deixa o do banco valendo no mês.
/// `ajustar_sempre` é a resposta do usuário ("sim, só neste mês").
fn conciliar(
    c: &Connection,
    e: &EntradaDaRodada,
    ocorrencia: &IdOcorrencia,
    movimentos: &[(String, Centavos, Data)],
    autor: &Autor,
    ajustar_sempre: bool,
    agora: &str,
) -> Resultado<Vec<Recibo>> {
    let mut recibos = Vec::new();
    for (movimento, valor, data) in movimentos {
        recibos.push(aplicar_na(
            c,
            &Alteracao::Conciliar {
                conciliacao: Conciliacao {
                    ocorrencia: ocorrencia.clone(),
                    movimento: movimento.clone(),
                    valor: *valor,
                    data: *data,
                    confirmada: true,
                },
            },
            autor,
            agora,
        )?);
    }
    // A sugestão pendente desta ocorrência, ou deste movimento noutra, perdeu o sentido. Quem
    // descarta é a regra: não conta como recusa do usuário.
    let descarte = match autor {
        Autor::Regra { .. } => autor.clone(),
        _ => autor_do_vigia("resposta"),
    };
    let sobrando: Vec<&Conciliacao> = e
        .conciliacoes
        .iter()
        .filter(|s| !s.confirmada)
        .filter(|s| {
            let usado = movimentos.iter().any(|m| m.0 == s.movimento);
            (s.ocorrencia == *ocorrencia && !usado) || (s.ocorrencia != *ocorrencia && usado)
        })
        .collect();
    for s in sobrando {
        let ainda = banco::existe(
            c,
            "SELECT 1 FROM conciliacoes
             WHERE ocorrencia = ?1 AND movimento = ?2 AND desfeita = 0 AND confirmada = 0",
            params![s.ocorrencia.to_string(), s.movimento],
        )?;
        if ainda {
            aplicar_na(
                c,
                &Alteracao::Desconciliar {
                    ocorrencia: s.ocorrencia.clone(),
                    movimento: s.movimento.clone(),
                },
                &descarte,
                agora,
            )?;
        }
    }
    // A compra e o IOF dela ficam presos: desfazer a compra leva o IOF.
    for (p, i) in pares_de_iof(&e.movimentos) {
        let (compra, iof) = (&e.movimentos[p].movimento, &e.movimentos[i].movimento);
        let vai = |id: &str| movimentos.iter().any(|m| m.0 == id);
        let ja_tem = e
            .conciliacoes
            .iter()
            .any(|x| x.confirmada && x.ocorrencia == *ocorrencia && x.movimento == *compra);
        if vai(iof) && (vai(compra) || ja_tem) {
            c.execute(
                "INSERT INTO vigia_efeitos (ocorrencia, achado, junto) VALUES (?1, ?2, ?3)
                 ON CONFLICT (ocorrencia, achado) DO UPDATE SET junto = excluded.junto",
                params![ocorrencia.to_string(), compra, iof],
            )?;
        }
    }
    let total = ja_conciliado(e, ocorrencia) + movimentos.iter().map(|m| m.1.0).sum::<i64>();
    let Some(o) = ocorrencia_de(e, ocorrencia) else {
        return Ok(recibos);
    };
    let fecha = ajustar_sempre
        || !aberta_para_o_banco(
            o,
            total,
            vigentes(&e.vigias, &ocorrencia.recorrente, ocorrencia.competencia),
        );
    if fecha && o.previsto.is_some_and(|p| p.0 != total) {
        let achados: Vec<&str> = movimentos.iter().map(|m| m.0.as_str()).collect();
        valor_do_mes(c, ocorrencia, &achados, Centavos(total), autor, agora)?;
    }
    Ok(recibos)
}

/// O que a prova mostrou vale no mês, preso aos `achados` para sair junto se forem
/// desfeitos.
fn valor_do_mes(
    c: &Connection,
    ocorrencia: &IdOcorrencia,
    achados: &[&str],
    valor: Centavos,
    autor: &Autor,
    agora: &str,
) -> Resultado<()> {
    aplicar_na(
        c,
        &Alteracao::Excecao {
            ocorrencia: ocorrencia.clone(),
            excecao: Excecao::ValorSoDesteMes { valor },
        },
        autor,
        agora,
    )?;
    let excecao: String = c.query_row(
        "SELECT id FROM excecoes WHERE ocorrencia = ?1 ORDER BY rowid DESC LIMIT 1",
        params![ocorrencia.to_string()],
        |l| l.get(0),
    )?;
    for achado in achados {
        c.execute(
            "INSERT INTO vigia_efeitos (ocorrencia, achado, excecao) VALUES (?1, ?2, ?3)
             ON CONFLICT (ocorrencia, achado) DO UPDATE SET excecao = excluded.excecao",
            params![ocorrencia.to_string(), achado, excecao],
        )?;
    }
    Ok(())
}

/// Liga o documento à ocorrência e, sem o débito ainda, informa o pagamento (regra 12), que
/// vale como o valor do mês.
fn vincular(
    c: &Connection,
    e: &EntradaDaRodada,
    d: &DocumentoAchado,
    ocorrencia: &IdOcorrencia,
    informar: Option<(Centavos, Data)>,
    autor: &Autor,
    agora: &str,
) -> Resultado<Vec<Recibo>> {
    let mut recibos = vec![aplicar_na(
        c,
        &Alteracao::VincularDocumento {
            alvo: AlvoDoDocumento::Ocorrencia {
                id: ocorrencia.clone(),
            },
            sha256: d.sha256.clone(),
            tipo_documento: tipo_do_documento(d),
            nome: d.nome.clone(),
            data: d.data,
        },
        autor,
        agora,
    )?];
    let Some((valor, data)) = informar.filter(|(v, _)| v.0 > 0) else {
        return Ok(recibos);
    };
    let recibo = aplicar_na(
        c,
        &Alteracao::InformarPagamento {
            ocorrencia: ocorrencia.clone(),
            valor,
            data,
            prova: Some(d.sha256.clone()),
            ordem: None,
            origem: OrigemDoPagamento::Comprovante,
        },
        autor,
        agora,
    )?;
    // Sem linha no histórico, a mesma prova já tinha sido contada.
    if !recibo.alteracao_id.is_empty() {
        let pagamento: String = c.query_row(
            "SELECT id FROM pagamento_informado WHERE ocorrencia = ?1 AND prova = ?2",
            params![ocorrencia.to_string(), d.sha256],
            |l| l.get(0),
        )?;
        c.execute(
            "INSERT INTO vigia_efeitos (ocorrencia, achado, pagamento) VALUES (?1, ?2, ?3)
             ON CONFLICT (ocorrencia, achado) DO UPDATE SET pagamento = excluded.pagamento",
            params![ocorrencia.to_string(), d.sha256, pagamento],
        )?;
        recibos.push(recibo);
        if ocorrencia_de(e, ocorrencia).is_some_and(|o| o.previsto.is_some_and(|p| p != valor)) {
            valor_do_mes(c, ocorrencia, &[&d.sha256], valor, autor, agora)?;
        }
    }
    Ok(recibos)
}

fn ids(recibos: &[Recibo]) -> Vec<String> {
    recibos.iter().map(|r| r.alteracao_id.clone()).collect()
}

/// Roda os vigias e grava o que decidiram. Cada ocorrência é uma transação: uma que falha não
/// derruba as outras.
pub(super) fn rodar(s: &mut PlanejamentoSqlite, hoje: Data) -> Resultado<ResumoDaRodada> {
    let e = montar(s, hoje)?;
    let rodada = avaliar(&e);
    let agora = rfc3339(s.agora());
    let mut resumo = ResumoDaRodada {
        perguntas: u32::try_from(rodada.perguntas.len()).unwrap_or(u32::MAX),
        ..ResumoDaRodada::default()
    };
    // O compromisso sem vigia também recebe o comprovante do débito dele (regra 13).
    let nomes: HashMap<String, String> = s
        .banco
        .conexao()
        .prepare("SELECT id, nome FROM recorrentes WHERE excluido IS NULL")?
        .query_map([], |l| Ok((l.get(0)?, l.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let nome = |id: &IdOcorrencia| nomes.get(&id.recorrente).cloned().unwrap_or_default();

    type DoBanco = Vec<(String, Centavos, Data)>;
    let mut por_ocorrencia: BTreeMap<&IdOcorrencia, (DoBanco, &str)> = BTreeMap::new();
    for acao in &rodada.acoes {
        if let Acao::Conciliar {
            ocorrencia,
            movimento,
            valor,
            data,
            vigia,
        } = acao
        {
            por_ocorrencia
                .entry(ocorrencia)
                .or_insert_with(|| (Vec::new(), vigia))
                .0
                .push((movimento.clone(), *valor, *data));
        }
    }
    for (ocorrencia, (movimentos, vigia)) in por_ocorrencia {
        if !nomes.contains_key(&ocorrencia.recorrente) {
            continue;
        }
        let tx = s.banco.conexao_mut().transaction()?;
        let feito = conciliar(
            &tx,
            &e,
            ocorrencia,
            &movimentos,
            &autor_do_vigia(vigia),
            false,
            &agora,
        )
        .and_then(|r| {
            tx.commit()?;
            Ok(r)
        });
        match feito {
            Ok(recibos) => resumo.conciliados.push(FeitoPeloVigia {
                alteracoes: ids(&recibos),
                ocorrencia: ocorrencia.clone(),
                nome: nome(ocorrencia),
                valor: Some(movimentos.iter().map(|m| m.1).sum()),
                vigia: vigia.to_owned(),
            }),
            Err(erro) => resumo.falhas.push(format!("{ocorrencia}: {erro}")),
        }
    }
    for acao in &rodada.acoes {
        let Acao::Vincular {
            ocorrencia,
            sha256,
            vigia,
            informar,
        } = acao
        else {
            continue;
        };
        let Some(d) = e.documentos.iter().find(|d| d.sha256 == *sha256) else {
            continue;
        };
        if !nomes.contains_key(&ocorrencia.recorrente) {
            continue;
        }
        let tx = s.banco.conexao_mut().transaction()?;
        let feito = vincular(
            &tx,
            &e,
            d,
            ocorrencia,
            *informar,
            &autor_do_vigia(vigia),
            &agora,
        )
        .and_then(|r| {
            tx.commit()?;
            Ok(r)
        });
        match feito {
            Ok(recibos) => resumo.vinculados.push(FeitoPeloVigia {
                alteracoes: ids(&recibos),
                ocorrencia: ocorrencia.clone(),
                nome: nome(ocorrencia),
                valor: d.valor,
                vigia: vigia.clone(),
            }),
            Err(erro) => resumo.falhas.push(format!("{ocorrencia}: {erro}")),
        }
    }
    Ok(resumo)
}

pub(super) fn perguntas(s: &PlanejamentoSqlite, hoje: Data) -> Resultado<Vec<Pergunta>> {
    Ok(avaliar(&montar(s, hoje)?).perguntas)
}

/// O recibo da resposta já dada a esta pergunta, enquanto não for desfeita.
fn resposta_dada(c: &Connection, pergunta: &str) -> Resultado<Option<Recibo>> {
    c.query_row(
        "SELECT recibo FROM vigia_respostas
         WHERE pergunta = ?1 AND historico_id NOT IN (SELECT original_id FROM desfeitos)",
        params![pergunta],
        |l| l.get::<_, String>(0),
    )
    .optional()?
    .map(|t| de_json(&t))
    .transpose()
}

fn invalida(motivo: &str) -> ErroDoPlanejamento {
    ErroDoPlanejamento::Invalida(motivo.to_owned())
}

/// A lista vigente do compromisso com um vigia trocado (`None` o tira).
fn trocar_vigia(
    c: &Connection,
    e: &EntradaDaRodada,
    ocorrencia: &IdOcorrencia,
    id: &str,
    troca: impl Fn(Vigia) -> Option<Vigia>,
    autor: &Autor,
    agora: &str,
) -> Resultado<Recibo> {
    let lista = e
        .vigias
        .iter()
        .filter(|v| v.recorrente == ocorrencia.recorrente && v.desde <= ocorrencia.competencia)
        .max_by_key(|v| v.desde)
        .ok_or_else(|| invalida("o compromisso não tem vigias"))?;
    let vigias = lista
        .vigias
        .iter()
        .cloned()
        .filter_map(|v| if v.id == id { troca(v) } else { Some(v) })
        .collect();
    aplicar_na(
        c,
        &Alteracao::DefinirVigias {
            recorrente: ocorrencia.recorrente.clone(),
            desde: lista.desde,
            vigias: Some(vigias),
        },
        autor,
        agora,
    )
}

/// A mudança de faixa que "alargar" vai fazer, para desfazer junto com a ligação.
fn faixa_alargada(
    e: &EntradaDaRodada,
    ocorrencia: &IdOcorrencia,
    vigia: &str,
    valor: Centavos,
) -> Option<FaixaAlargada> {
    let lista = e
        .vigias
        .iter()
        .filter(|v| v.recorrente == ocorrencia.recorrente && v.desde <= ocorrencia.competencia)
        .max_by_key(|v| v.desde)?;
    let antes = lista.vigias.iter().find(|v| v.id == vigia)?.faixa?;
    let depois = Faixa {
        de: antes.de.min(valor),
        ate: antes.ate.max(valor),
    };
    (antes != depois).then(|| FaixaAlargada {
        recorrente: lista.recorrente.clone(),
        desde: lista.desde,
        vigia: vigia.to_owned(),
        antes,
        depois,
    })
}

/// O que ainda resta do movimento e do IOF dele, para conciliar.
fn linhas_do_pagamento(e: &EntradaDaRodada, movimento: &str) -> Vec<(String, Centavos, Data)> {
    let Some(n) = e.movimentos.iter().position(|m| m.movimento == movimento) else {
        return Vec::new();
    };
    let iof = pares_de_iof(&e.movimentos).get(&n).copied();
    [Some(n), iof]
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let m = &e.movimentos[i];
            let usado: i64 = e
                .conciliacoes
                .iter()
                .filter(|c| c.confirmada && c.movimento == m.movimento)
                .map(|c| c.valor.0.abs())
                .sum();
            let resta = m.valor.0.abs() - usado;
            (resta > 0).then(|| (m.movimento.clone(), Centavos(resta), m.data))
        })
        .collect()
}

/// O achado escolhido numa pergunta vira a ligação da ocorrência.
fn ligar(
    c: &Connection,
    e: &EntradaDaRodada,
    ocorrencia: &IdOcorrencia,
    achado: &Achado,
    autor: &Autor,
    agora: &str,
) -> Resultado<Recibo> {
    let recibos = match achado {
        Achado::Movimento(m) => {
            // A pergunta mostra a compra com o IOF dentro; grava-se cada linha.
            let linhas = linhas_do_pagamento(e, &m.movimento);
            if linhas.is_empty() {
                return Err(invalida("esse movimento já foi usado"));
            }
            conciliar(c, e, ocorrencia, &linhas, autor, true, agora)?
        }
        Achado::Documento(d) => {
            let informar = d
                .valor
                .filter(|_| {
                    d.comprova_pagamento
                        && ocorrencia_de(e, ocorrencia)
                            .is_none_or(|o| o.pago_informado.is_none() && o.conciliado.is_none())
                })
                .map(|v| (Centavos(v.0.abs()), d.data.unwrap_or(e.hoje)));
            vincular(c, e, d, ocorrencia, informar, autor, agora)?
        }
    };
    recibos
        .into_iter()
        .next()
        .ok_or_else(|| invalida("nada a gravar"))
}

/// O vigia de documento de um compromisso que nasceu de um documento sem dono.
fn vigia_do_documento(d: &DocumentoAchado) -> Option<Vigia> {
    let digitos: Option<String> = d
        .doc
        .as_deref()
        .map(padrao_do_documento)
        .and_then(|p| p.into_iter().collect());
    let doc = digitos.filter(|d: &String| !d.is_empty());
    let nome = if doc.is_none() {
        d.favorecido.clone()
    } else {
        None
    };
    let vigia = Vigia {
        id: String::new(),
        estado: EstadoDoVigia::Ativo,
        procura: Procura::Documento {
            tipo: Some(d.tipo.clone()).filter(|t| !t.trim().is_empty()),
            quem: Quem {
                texto: None,
                nome,
                doc,
            },
        },
        faixa: d.valor.map(|v| {
            let v = v.0.abs();
            let folga = (v / 10).max(500);
            Faixa {
                de: Centavos((v - folga).max(0)),
                ate: Centavos(v + folga),
            }
        }),
    };
    vigia.motivo_de_invalidez().is_none().then_some(vigia)
}

#[allow(clippy::too_many_arguments)]
fn compromisso_novo(
    c: &Connection,
    e: &EntradaDaRodada,
    d: &DocumentoAchado,
    recorrente: NovoRecorrente,
    vigiar: bool,
    autor: &Autor,
    agora: &str,
) -> Resultado<Recibo> {
    let desde = recorrente.primeira_versao.desde;
    let informa = matches!(recorrente.natureza, Natureza::Saida | Natureza::Entrada);
    let recibo = aplicar_na(
        c,
        &Alteracao::CriarRecorrente {
            recorrente,
            origem: None,
        },
        autor,
        agora,
    )?;
    let Some((rec, excecoes, conciliacoes, _)) = banco::carregar_um(c, &recibo.alvo)? else {
        return Err(ErroDoPlanejamento::NaoEncontrado(recibo.alvo));
    };
    // A primeira ocorrência: é dela o documento.
    let primeira = crate::projetar(
        &rec,
        &excecoes,
        &conciliacoes,
        desde,
        desde.somar_meses(12),
        e.hoje,
    )
    .into_iter()
    .next();
    if let Some(o) = primeira {
        let informar = d
            .valor
            .filter(|_| d.comprova_pagamento && informa)
            .map(|v| (Centavos(v.0.abs()), d.data.unwrap_or(e.hoje)));
        vincular(c, e, d, &o.id, informar, autor, agora)?;
    }
    if let Some(vigia) = vigia_do_documento(d).filter(|_| vigiar) {
        aplicar_na(
            c,
            &Alteracao::DefinirVigias {
                recorrente: rec.id,
                desde,
                vigias: Some(vec![vigia]),
            },
            autor,
            agora,
        )?;
    }
    Ok(recibo)
}

/// Aplica a resposta do usuário dentro da transação.
fn aplicar_resposta(
    c: &Connection,
    e: &EntradaDaRodada,
    p: &Pergunta,
    resposta: Resposta,
    autor: &Autor,
    agora: &str,
) -> Resultado<Recibo> {
    let achado = |chave: &str| {
        p.achados
            .iter()
            .find(|a| a.chave() == chave)
            .ok_or_else(|| invalida("esse achado não é desta pergunta"))
    };
    let ocorrencia = || {
        p.ocorrencia
            .as_ref()
            .ok_or_else(|| invalida("a pergunta não é de uma ocorrência"))
    };
    let exige = |motivos: &[Motivo]| {
        if motivos.contains(&p.motivo) {
            Ok(())
        } else {
            Err(invalida("essa resposta não serve para esta pergunta"))
        }
    };
    let recusar = |achados: Vec<String>| {
        aplicar_na(
            c,
            &Alteracao::RecusarNoVigia {
                pergunta: p.id.clone(),
                recorrente: None,
                ocorrencia: p.ocorrencia.clone(),
                achados,
            },
            autor,
            agora,
        )
    };
    let documento = || match p.achados.first() {
        Some(Achado::Documento(d)) => Ok(d),
        _ => Err(invalida("a pergunta não traz um documento")),
    };
    match resposta {
        Resposta::Escolher { achado: chave } => {
            exige(&[Motivo::Empate, Motivo::ForaDaFaixa])?;
            ligar(c, e, ocorrencia()?, achado(&chave)?, autor, agora)
        }
        Resposta::SoNesteMes { achado: chave } => {
            exige(&[Motivo::ForaDaFaixa])?;
            ligar(c, e, ocorrencia()?, achado(&chave)?, autor, agora)
        }
        Resposta::AlargarFaixa { achado: chave } => {
            exige(&[Motivo::ForaDaFaixa])?;
            let escolhido = achado(&chave)?;
            let valor = match escolhido {
                Achado::Movimento(m) => Some(m.valor.0.abs()),
                Achado::Documento(d) => d.valor.map(|v| v.0.abs()),
            };
            let vigia = p.vigia.as_deref().ok_or_else(|| invalida("sem vigia"))?;
            let o = ocorrencia()?;
            let alargada = valor.and_then(|v| faixa_alargada(e, o, vigia, Centavos(v)));
            if let Some(valor) = valor {
                trocar_vigia(
                    c,
                    e,
                    ocorrencia()?,
                    vigia,
                    |mut v| {
                        v.faixa = v.faixa.map(|f| Faixa {
                            de: f.de.min(Centavos(valor)),
                            ate: f.ate.max(Centavos(valor)),
                        });
                        Some(v)
                    },
                    autor,
                    agora,
                )?;
            }
            let recibo = ligar(c, e, o, escolhido, autor, agora)?;
            if let Some(alargada) = alargada {
                c.execute(
                    "INSERT INTO vigia_efeitos (ocorrencia, achado, faixa) VALUES (?1, ?2, ?3)
                     ON CONFLICT (ocorrencia, achado) DO UPDATE SET faixa = excluded.faixa",
                    params![o.to_string(), escolhido.chave(), json(&alargada)?],
                )?;
            }
            Ok(recibo)
        }
        Resposta::Nenhum => {
            exige(&[Motivo::Empate])?;
            recusar(p.achados.iter().map(|a| a.chave().to_owned()).collect())
        }
        Resposta::NaoE => {
            exige(&[Motivo::ForaDaFaixa])?;
            recusar(p.achados.iter().map(|a| a.chave().to_owned()).collect())
        }
        Resposta::ValeOBanco => {
            exige(&[Motivo::Divergencia])?;
            let o = ocorrencia()?;
            let mut primeiro = None;
            for pagamento in banco::ler_pagamentos(c, Some(&o.recorrente), false)?
                .remove(&o.recorrente)
                .unwrap_or_default()
                .into_iter()
                .filter(|x| x.ocorrencia == *o)
            {
                let recibo = aplicar_na(
                    c,
                    &Alteracao::DesfazerPagamento {
                        pagamento: pagamento.id,
                    },
                    autor,
                    agora,
                )?;
                primeiro.get_or_insert(recibo);
            }
            primeiro.ok_or_else(|| invalida("não há pagamento informado"))
        }
        Resposta::ValeOInformado => {
            exige(&[Motivo::Divergencia])?;
            let o = ocorrencia()?;
            let mut primeiro = None;
            for a in &p.achados {
                let recibo = aplicar_na(
                    c,
                    &Alteracao::Desconciliar {
                        ocorrencia: o.clone(),
                        movimento: a.chave().to_owned(),
                    },
                    autor,
                    agora,
                )?;
                primeiro.get_or_insert(recibo);
            }
            primeiro.ok_or_else(|| invalida("não há conciliação"))
        }
        Resposta::CompromissoNovo { recorrente, vigiar } => {
            exige(&[Motivo::SemDono])?;
            compromisso_novo(c, e, documento()?, *recorrente, vigiar, autor, agora)
        }
        Resposta::LigarA { ocorrencia } => {
            exige(&[Motivo::SemDono])?;
            let d = documento()?;
            let informar = d
                .valor
                .filter(|_| d.comprova_pagamento)
                .map(|v| (Centavos(v.0.abs()), d.data.unwrap_or(e.hoje)));
            vincular(c, e, d, &ocorrencia, informar, autor, agora)?
                .into_iter()
                .next()
                .ok_or_else(|| invalida("nada a gravar"))
        }
        Resposta::NaoEMeu => {
            exige(&[Motivo::SemDono])?;
            recusar(Vec::new())
        }
        Resposta::Ativar | Resposta::Descartar => {
            exige(&[Motivo::Rascunho])?;
            let vigia = p.vigia.as_deref().ok_or_else(|| invalida("sem vigia"))?;
            let ativar = matches!(resposta, Resposta::Ativar);
            trocar_vigia(
                c,
                e,
                ocorrencia()?,
                vigia,
                |mut v| {
                    v.estado = EstadoDoVigia::Ativo;
                    ativar.then_some(v)
                },
                autor,
                agora,
            )
        }
    }
}

/// Responde uma pergunta. Idempotente pelo id: a mesma pergunta respondida de novo devolve o
/// recibo de antes (a menos que a resposta tenha sido desfeita).
pub(super) fn responder(
    s: &mut PlanejamentoSqlite,
    pergunta: &str,
    resposta: Resposta,
    hoje: Data,
    autor: &Autor,
) -> Resultado<Recibo> {
    if let Some(recibo) = resposta_dada(s.banco.conexao(), pergunta)? {
        return Ok(recibo);
    }
    let e = montar(s, hoje)?;
    let p = avaliar(&e)
        .perguntas
        .into_iter()
        .find(|p| p.id == pergunta)
        .ok_or_else(|| ErroDoPlanejamento::NaoEncontrado(format!("pergunta {pergunta}")))?;
    let agora = rfc3339(s.agora());
    let tx = s.banco.conexao_mut().transaction()?;
    let recibo = aplicar_resposta(&tx, &e, &p, resposta, autor, &agora)?;
    tx.execute(
        "INSERT INTO vigia_respostas (pergunta, historico_id, recibo) VALUES (?1, ?2, ?3)
         ON CONFLICT (pergunta) DO UPDATE
         SET historico_id = excluded.historico_id, recibo = excluded.recibo",
        params![pergunta, recibo.alteracao_id, json(&recibo)?],
    )?;
    tx.commit()?;
    Ok(recibo)
}

/// As luzes das ocorrências do período (as do período e as atrasadas de antes), na ordem do
/// controle.
pub(super) fn luzes(
    s: &PlanejamentoSqlite,
    periodo: &Periodo,
    hoje: Data,
) -> Resultado<Vec<(IdOcorrencia, Luzes)>> {
    let controle = s.controle(periodo, Filtro::Todos, None, hoje)?;
    let c = s.banco.conexao();
    let vigias = banco::ler_vigias(c, None)?;
    let coletas = s.coletas.as_ref().map(|f| f.coletas());
    let mut linhas: Vec<Ocorrencia> = controle.atrasadas_de_antes;
    linhas.extend(controle.linhas);
    ordenar(&mut linhas, &controle.grupos);
    linhas
        .into_iter()
        .map(|o| {
            let documentado = banco::ler_documentos(c, &o.id.recorrente, Some(&o.id.to_string()))?
                .iter()
                .any(|d| matches!(&d.alvo, AlvoDoDocumento::Ocorrencia { .. }));
            let luzes = luzes_da_ocorrencia(
                vigentes(&vigias, &o.id.recorrente, o.id.competencia),
                o.conciliado.is_some(),
                documentado,
                coletas.as_deref(),
                hoje,
            );
            Ok((o.id, luzes))
        })
        .collect()
}

/// O pré-teste, sobre o histórico, dos vigias mais novos de cada compromisso (o conjunto
/// deles), na ordem pedida.
pub(super) fn pre_testes(
    s: &PlanejamentoSqlite,
    recorrentes: &[String],
    hoje: Data,
) -> Resultado<Vec<PreTeste>> {
    let e = montar(s, hoje)?;
    Ok(recorrentes
        .iter()
        .map(|recorrente| {
            let vigias = e
                .vigias
                .iter()
                .filter(|v| v.recorrente == *recorrente)
                .max_by_key(|v| v.desde)
                .map_or(&[][..], |v| &v.vigias);
            pre_testar(recorrente, vigias, &e.vigias, &e.historico, &e.movimentos)
        })
        .collect())
}

/// Cria, como rascunho, o vigia do banco de cada compromisso que nunca teve vigia e já tem
/// ao menos dois pagamentos provados. Devolve o que criou.
pub(super) fn propor(
    s: &mut PlanejamentoSqlite,
    hoje: Data,
) -> Resultado<Vec<VigiasDoCompromisso>> {
    let dados = carregar_dados(s.banco.conexao())?;
    let inicio = dados
        .inicio
        .unwrap_or_else(|| hoje.somar_dias(-DIAS_SEM_INICIO));
    let movimentos = s
        .movimentos
        .movimentos(hoje.somar_dias(-DIAS_DO_HISTORICO), hoje);
    let historico = historico_pago(s, &dados, hoje, inicio);
    let mut novos = Vec::new();
    for rec in ativos(&dados) {
        let ja_teve = banco::existe(
            s.banco.conexao(),
            "SELECT 1 FROM vigias WHERE recorrente_id = ?1",
            params![rec.id],
        )?;
        let Some(primeira) = rec.versoes.first() else {
            continue;
        };
        if ja_teve || rec.natureza == Natureza::DescontoEmFolha {
            continue;
        }
        let dele: Vec<Paga> = historico
            .iter()
            .filter(|p| p.ocorrencia.recorrente == rec.id)
            .cloned()
            .collect();
        let vigias = rascunhos_do_historico(&dele, &movimentos);
        if !vigias.is_empty() {
            novos.push(VigiasDoCompromisso {
                recorrente: rec.id.clone(),
                desde: primeira.desde,
                vigias,
            });
        }
    }
    for n in &novos {
        s.aplicar(
            Alteracao::DefinirVigias {
                recorrente: n.recorrente.clone(),
                desde: n.desde,
                vigias: Some(n.vigias.clone()),
            },
            Autor::Regra {
                regra: REGRA_DE_PROPOR.to_owned(),
            },
        )?;
    }
    Ok(novos)
}
