//! A execução das chamadas de ferramenta de UMA ordem: valida o nome contra a lista fechada,
//! lê os argumentos, chama [`FerramentasDaOrdem`] e monta a saída (JSON) que o modelo lê.
//!
//! Regras que valem aqui, e não no modelo:
//! - nome fora da lista: recusado sem executar (F2-CA-06);
//! - ocorrência ambígua (outra aberta com o mesmo nome): não aplica nem propõe, a menos que o
//!   usuário tenha escolhido aquela (resposta a pergunta) ou partido dela (F2-CA-02);
//! - o que a Rita escolheu sem o usuário ter dito (`centro`, `grupo`) vai como sugerido.

use std::collections::BTreeMap;

use sbf_planejamento::{
    Centavos, Competencia, Data, EstadoDaOcorrencia, OcorrenciaDoHub, PagamentoDoHub, ProvaDoHub,
};
use sbf_regras::definicao::normalizar;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ordens::ferramentas::{
    AchadoParaTras, CandidatoDeMovimento, CompromissoAchado, FERRAMENTAS_DA_ORDEM,
    FerramentasDaOrdem, NovoAvulso, PERGUNTAR, PedidoDePadrao, PedidoDePausa, PedidoDeRetomada,
    PistaDoDocumento, mes_de_referencia, mes_do_texto, resolver_mes_sem_ano,
};
use crate::ordens::formato::{dia, reais};
use crate::ordens::mascara::mascarar;
use crate::ordens::similar::similaridade;
use crate::ordens::tipos::{
    Aplicada, DocumentoDaOrdem, NaturezaDaProposta, Opcao, Ordem, Pergunta, PropostaDaOrdem,
};

/// Quantos achados de cada lista a busca "para trás" mostra ao modelo.
const MAXIMO_DE_EXATAS: usize = 40;
const MAXIMO_DE_AMBIGUAS: usize = 20;
/// Quantos débitos uma chamada de `propor_conciliacoes` aceita.
const MAXIMO_DE_DEBITOS_POR_CHAMADA: usize = 30;

/// O que uma chamada devolveu ao modelo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saida {
    /// O JSON, em texto (o laço o mascara e o põe num bloco de dados).
    pub texto: String,
    /// A chamada foi recusada sem executar nada (nome fora da lista, teto, argumento inválido).
    pub recusada: bool,
}

fn erro(msg: impl Into<String>) -> Saida {
    Saida {
        texto: json!({"erro": msg.into()}).to_string(),
        recusada: false,
    }
}

fn recusa(msg: impl Into<String>) -> Saida {
    Saida {
        texto: json!({"erro": msg.into()}).to_string(),
        recusada: true,
    }
}

fn ok(v: &Value) -> Saida {
    Saida {
        texto: v.to_string(),
        recusada: false,
    }
}

/// A ocorrência está devida: ainda falta pagar, ou nem valor tem e ninguém pagou.
fn aberta(o: &OcorrenciaDoHub) -> bool {
    if matches!(
        o.estado,
        EstadoDaOcorrencia::Conciliada | EstadoDaOcorrencia::Dispensada
    ) {
        return false;
    }
    o.falta.0 > 0 || (o.previsto.is_none() && o.informado.0 == 0 && o.conciliado.0 == 0)
}

fn ocorrencia_json(o: &OcorrenciaDoHub) -> Value {
    json!({
        "id": o.id,
        "nome": o.nome,
        "vencimento": o.vencimento.to_string(),
        "previsto_centavos": o.previsto.map(|c| c.0),
        "informado_centavos": o.informado.0,
        "conciliado_centavos": o.conciliado.0,
        "falta_centavos": o.falta.0,
        "estado": serde_json::to_value(o.estado).unwrap_or(Value::Null),
        "centro": o.centro,
        "grupo": o.grupo,
        "sem_valor_confirmado": o.sem_valor_confirmado,
    })
}

fn ocorrencia_completa_json(o: &OcorrenciaDoHub, ordem_id: &str) -> Value {
    let ordem_id = ordem_id.to_owned();
    let mut v = ocorrencia_json(o);
    v["pagamentos"] = json!(
        o.pagamentos
            .iter()
            .map(|p| json!({
                "id": p.id,
                "da_propria_ordem": p.ordem.as_deref() == Some(ordem_id.as_str()),
                "valor_centavos": p.valor.0,
                "data": p.data.to_string(),
                "origem": p.origem.texto(),
            }))
            .collect::<Vec<_>>()
    );
    v["provas"] = json!(
        o.provas
            .iter()
            .map(|p| match p {
                ProvaDoHub::Documento { tipo, nome, data } => json!({
                    "tipo_de_prova": "documento",
                    "tipo": serde_json::to_value(tipo).unwrap_or(Value::Null),
                    "nome": nome,
                    "data": data.map(|d| d.to_string()),
                }),
                ProvaDoHub::Conciliacao { data, valor, .. } => json!({
                    "tipo_de_prova": "conciliacao",
                    "data": data.to_string(),
                    "valor_centavos": valor.0,
                }),
            })
            .collect::<Vec<_>>()
    );
    v
}

fn texto_do(args: &Value, chave: &str) -> Result<String, String> {
    let t = args
        .get(chave)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("falta `{chave}`"))?;
    if t.chars().count() > 200 {
        return Err(format!("`{chave}` é longo demais"));
    }
    Ok(t.to_owned())
}

fn centavos_do(args: &Value, chave: &str) -> Result<Option<Centavos>, String> {
    match args.get(chave) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_i64() {
            Some(n) if (1..=100_000_000_000).contains(&n) => Ok(Some(Centavos(n))),
            _ => Err(format!(
                "`{chave}` deve ser um inteiro de centavos maior que zero"
            )),
        },
    }
}

/// Um mês `AAAA-MM` (ou o dia `AAAA-MM-DD`, de onde só o mês vale) de um argumento.
fn competencia_do(args: &Value, chave: &str) -> Result<Competencia, String> {
    let t = texto_do(args, chave)?;
    let mes = if t.len() == 10 && t.as_bytes().get(7) == Some(&b'-') {
        &t[..7]
    } else {
        t.as_str()
    };
    Competencia::de_texto(mes)
        .ok_or_else(|| format!("`{chave}` deve ser um mês no formato AAAA-MM"))
}

/// `valor` aparece no texto da ordem (normalizado, com fronteira de palavra)?
fn esta_no_texto(texto_normalizado: &str, valor: &str) -> bool {
    let v = normalizar(valor);
    !v.is_empty() && format!(" {texto_normalizado} ").contains(&format!(" {v} "))
}

/// O estado de uma ordem enquanto o laço executa as chamadas.
pub(crate) struct Despacho<'a> {
    ordem: &'a Ordem,
    ferramentas: &'a mut dyn FerramentasDaOrdem,
    hoje: Data,
    texto_normalizado: String,
    movimentos: BTreeMap<String, String>,
    /// Os débitos da última busca "para trás", por apelido estável (`m` + hexadecimal), com
    /// "é exata?". O modelo só vê o apelido.
    achados: BTreeMap<String, (AchadoParaTras, bool)>,
    pub aplicadas: Vec<Aplicada>,
    pub propostas: Vec<PropostaDaOrdem>,
    pub perguntas: Vec<Pergunta>,
    /// A ordem trouxe um comprovante que não foi lido e o modelo tentou informar pagamento: a
    /// resposta ao usuário diz isso (F3-CA-07).
    pub comprovante_nao_lido: bool,
}

/// O padrão de reconhecimento leu o comprovante: o documento não está protegido nem sem padrão e
/// tem ao menos um campo extraído (`valor_centavos`, `data`, `id_transacao`, `favorecido`).
fn documento_lido(d: &DocumentoDaOrdem) -> bool {
    let sem_leitura = d
        .campos
        .get("estado")
        .is_some_and(|e| matches!(e.as_str(), "protegido" | "nao_reconhecido"));
    !sem_leitura
        && ["valor_centavos", "data", "id_transacao", "favorecido"]
            .iter()
            .any(|c| d.campos.get(*c).is_some_and(|v| !v.trim().is_empty()))
}

impl<'a> Despacho<'a> {
    pub fn novo(ordem: &'a Ordem, ferramentas: &'a mut dyn FerramentasDaOrdem) -> Self {
        Self {
            ordem,
            ferramentas,
            hoje: ordem.dia_do_envio,
            texto_normalizado: normalizar(&ordem.texto),
            movimentos: BTreeMap::new(),
            achados: BTreeMap::new(),
            aplicadas: Vec::new(),
            propostas: Vec::new(),
            perguntas: Vec::new(),
            comprovante_nao_lido: false,
        }
    }

    /// A opção que o usuário escolheu, se a ordem responde a uma pergunta.
    fn escolha(&self) -> Option<&str> {
        self.ordem.responde_a.as_ref().map(|(_, o)| o.as_str())
    }

    /// `id` é o que o usuário escolheu: o botão que ele tocou, ou uma das opções da pergunta
    /// aberta que o texto livre dele respondeu (F2-CA-03).
    fn escolhida(&self, id: &str) -> bool {
        self.escolha() == Some(id)
            || self
                .ordem
                .pergunta_aberta
                .as_ref()
                .is_some_and(|q| q.opcoes.iter().any(|o| o.id == id))
    }

    /// Executa uma chamada. Nome fora da lista: recusa sem tocar em nada.
    pub fn executar(&mut self, nome: &str, args: &Value) -> Saida {
        if nome != PERGUNTAR && !FERRAMENTAS_DA_ORDEM.contains(&nome) {
            return recusa(format!(
                "a ferramenta `{nome}` não existe para você: use só as ferramentas listadas. Nada foi executado."
            ));
        }
        let r = match nome {
            "listar_ocorrencias" => self.listar_ocorrencias(args),
            "ver_ocorrencia" => self.ver_ocorrencia(args),
            "buscar_compromisso" => self.buscar_compromisso(args),
            "listar_centros" => self.listar_centros(),
            "candidatos_de_conciliacao" => self.candidatos(args),
            "procurar_para_tras" => self.procurar_para_tras(args),
            "informar_pagamento" => self.informar_pagamento(args),
            "desfazer_pagamento" => self.desfazer_pagamento(args),
            "vincular_documento" => self.vincular_documento(args),
            "propor_conciliacao" => self.propor_conciliacao(args),
            "propor_conciliacoes" => self.propor_conciliacoes(args),
            "propor_compromisso_avulso" => self.propor_avulso(args),
            "propor_mudanca_de_centro" => self.propor_centro(args),
            "propor_pausa" => self.propor_pausa(args),
            "propor_retomada" => self.propor_retomada(args),
            "propor_padrao" => self.propor_padrao(args),
            _ => self.perguntar(args),
        };
        r.unwrap_or_else(erro)
    }

    // ------------------------------------------------------------------ leitura

    fn listar_ocorrencias(&mut self, args: &Value) -> Result<Saida, String> {
        let so_atrasadas = args
            .get("so_atrasadas")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let visao = self.ferramentas.ocorrencias(self.hoje)?;
        let lista = |v: &[OcorrenciaDoHub]| v.iter().map(ocorrencia_json).collect::<Vec<_>>();
        Ok(ok(&json!({
            "hoje": self.hoje.to_string(),
            "ciclo": {"inicio": visao.ciclo.inicio.to_string(), "fim": visao.ciclo.fim.to_string()},
            "no_ciclo": if so_atrasadas { Vec::new() } else { lista(&visao.no_ciclo) },
            "atrasadas_de_antes": lista(&visao.em_atraso_de_antes),
            "valores": "em centavos",
        })))
    }

    fn ver_ocorrencia(&mut self, args: &Value) -> Result<Saida, String> {
        let id = texto_do(args, "ocorrencia")?;
        match self.ferramentas.ocorrencia(&id, self.hoje)? {
            Some(o) => Ok(ok(&ocorrencia_completa_json(&o, &self.ordem.id))),
            None => Err("não achei essa ocorrência no ciclo nem entre as atrasadas".to_owned()),
        }
    }

    fn buscar_compromisso(&mut self, args: &Value) -> Result<Saida, String> {
        let nome = texto_do(args, "nome")?;
        let achados = self.ferramentas.buscar_compromisso(&nome, self.hoje)?;
        let melhor = achados.iter().map(|a| a.similaridade).max().unwrap_or(0);
        let abertas_do_melhor: usize = achados
            .iter()
            .filter(|a| a.similaridade == melhor)
            .map(|a| a.ocorrencias.iter().filter(|o| aberta(o)).count())
            .sum();
        let mut v = json!({
            "compromissos": achados.iter().map(|a| json!({
                "recorrente": a.recorrente,
                "nome": a.nome,
                "grupo": a.grupo,
                "centro": a.centro,
                "similaridade": a.similaridade,
                "ocorrencias": a.ocorrencias.iter().map(ocorrencia_json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "valores": "em centavos",
        });
        if achados.is_empty() {
            v["aviso"] = json!(
                "nenhum compromisso parecido: se a ordem é um pagamento, pode ser um compromisso avulso (`propor_compromisso_avulso`)"
            );
        } else if abertas_do_melhor >= 2
            && self.escolha().is_none()
            && self.ordem.ocorrencia.is_none()
        {
            v["ambiguidade"] = json!(
                "há mais de uma ocorrência aberta para esse nome: não aplique nem proponha; chame `perguntar` com uma opção por candidato (id = id da ocorrência; rótulo = vencimento e valor)"
            );
        }
        Ok(ok(&v))
    }

    fn listar_centros(&mut self) -> Result<Saida, String> {
        let c = self.ferramentas.catalogo()?;
        Ok(ok(&json!({"centros": c.centros, "grupos": c.grupos})))
    }

    fn candidatos(&mut self, args: &Value) -> Result<Saida, String> {
        let id = texto_do(args, "ocorrencia")?;
        let lista = self.ferramentas.candidatos_de_conciliacao(&id)?;
        let mut saida = Vec::new();
        for c in lista.iter().take(10) {
            let CandidatoDeMovimento {
                movimento,
                data,
                valor,
                descricao,
                contraparte,
                diferenca,
            } = c;
            let existente = self
                .movimentos
                .iter()
                .find(|(_, real)| *real == movimento)
                .map(|(a, _)| a.clone());
            let alias = existente.unwrap_or_else(|| {
                let a = format!("m{}", self.movimentos.len() + 1);
                self.movimentos.insert(a.clone(), movimento.clone());
                a
            });
            saida.push(json!({
                "id": alias,
                "data": data.to_string(),
                "valor_centavos": valor.0,
                "descricao": descricao,
                "contraparte": contraparte,
                "diferenca_centavos": diferenca.map(|d| d.0),
            }));
        }
        Ok(ok(&json!({"candidatos": saida, "valores": "em centavos"})))
    }

    // ------------------------------------------------------------------ ambiguidade

    /// Outra ocorrência aberta com o mesmo nome: a ordem não diz qual. Só passa se o usuário
    /// escolheu esta (resposta a pergunta) ou partiu dela.
    fn conferir_ambiguidade(&mut self, alvo: &str) -> Result<(), Saida> {
        if self.escolhida(alvo) || self.ordem.ocorrencia.as_deref() == Some(alvo) {
            return Ok(());
        }
        let visao = self.ferramentas.ocorrencias(self.hoje).map_err(erro)?;
        let todas: Vec<&OcorrenciaDoHub> = visao
            .no_ciclo
            .iter()
            .chain(visao.em_atraso_de_antes.iter())
            .collect();
        let Some(o) = todas.iter().find(|o| o.id == alvo) else {
            return Ok(());
        };
        let nome = normalizar(&o.nome);
        let outras: Vec<&&OcorrenciaDoHub> = todas
            .iter()
            .filter(|x| x.id != alvo && aberta(x) && normalizar(&x.nome) == nome)
            .collect();
        if outras.is_empty() {
            return Ok(());
        }
        let candidatos: Vec<Value> = outras
            .iter()
            .map(|x| **x)
            .chain(std::iter::once(*o))
            .map(|x| {
                json!({
                    "id": x.id,
                    "rotulo": format!(
                        "{}, vence {}, {}",
                        x.nome,
                        dia(x.vencimento),
                        x.previsto.map_or_else(|| "sem valor".to_owned(), reais)
                    ),
                })
            })
            .collect();
        Err(Saida {
            texto: json!({
                "erro": "ambiguidade: há mais de uma ocorrência aberta com esse nome e o usuário não disse qual. Nada foi aplicado. Chame `perguntar` com estas opções.",
                "candidatos": candidatos,
            })
            .to_string(),
            recusada: true,
        })
    }

    /// A data de um pagamento que ninguém datou: o dia da ordem. Com o card de um ciclo já
    /// encerrado em foco, o vencimento da ocorrência (o pagamento era daquele ciclo), nunca depois
    /// do dia da ordem.
    fn data_padrao(&self, ocorrencia: &OcorrenciaDoHub) -> Data {
        match self.ordem.ciclo {
            Some(c) if c.fim < self.hoje => ocorrencia.vencimento.min(self.hoje),
            _ => self.hoje,
        }
    }

    // ------------------------------------------------------------------ aplica

    fn informar_pagamento(&mut self, args: &Value) -> Result<Saida, String> {
        let id = texto_do(args, "ocorrencia")?;
        if let Err(s) = self.conferir_ambiguidade(&id) {
            return Ok(s);
        }
        let atual = self
            .ferramentas
            .ocorrencia(&id, self.hoje)?
            .ok_or("não achei essa ocorrência no ciclo nem entre as atrasadas")?;
        // Com comprovante na ordem: o que o padrão de reconhecimento tirou dele vale; a leitura
        // da imagem pela Rita, não. Documento protegido, não reconhecido ou sem campos: nada
        // se informa (F3-CA-07).
        let do_documento = match &self.ordem.documento {
            Some(d) if !documento_lido(d) => {
                self.comprovante_nao_lido = true;
                return Ok(recusa(
                    "o comprovante não foi lido (protegido por senha, não reconhecido ou sem campos): não informe o pagamento com dado seu. Nada foi aplicado; diga ao usuário que o comprovante não foi lido.",
                ));
            }
            Some(d) => Some(d),
            None => None,
        };
        let valor_do_documento = do_documento
            .and_then(|d| d.campos.get("valor_centavos"))
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|v| (1..=100_000_000_000).contains(v))
            .map(Centavos);
        let valor_do_modelo = centavos_do(args, "valor_centavos")?;
        if let (Some(doc), Some(modelo)) = (valor_do_documento, valor_do_modelo)
            && doc != modelo
        {
            return Ok(recusa(format!(
                "o valor não bate com o do comprovante ({} no comprovante, {} no que você mandou). Nada foi aplicado. Chame `perguntar` com duas opções: o valor do comprovante e o valor da ordem.",
                reais(doc),
                reais(modelo)
            )));
        }
        let valor = match valor_do_documento.or(valor_do_modelo) {
            Some(v) => v,
            None if atual.falta.0 > 0 => atual.falta,
            None => {
                return Err("sem valor: a ocorrência não tem o que falta pagar. Não invente: chame `perguntar` e peça o valor ao usuário.".to_owned());
            }
        };
        let data_do_documento = do_documento
            .and_then(|d| d.campos.get("data"))
            .and_then(|d| Data::de_iso(d.trim()));
        let quando = match (data_do_documento, args.get("data").and_then(Value::as_str)) {
            (Some(d), _) => d,
            (None, Some(d)) => Data::de_iso(d).ok_or("`data` deve ser AAAA-MM-DD")?,
            (None, None) => self.data_padrao(&atual),
        };
        if quando > self.hoje {
            return Err("a data não pode ser depois do dia da ordem".to_owned());
        }
        let id_do_pix = self
            .ordem
            .documento
            .as_ref()
            .and_then(|d| d.campos.get("id_transacao"))
            .map(String::as_str);
        let a = self.ferramentas.informar_pagamento(
            &self.ordem.id,
            &id,
            valor,
            quando,
            self.hoje,
            id_do_pix,
        )?;
        if let Some(alteracao_id) = &a.alteracao_id
            && !self
                .aplicadas
                .iter()
                .any(|x| &x.alteracao_id == alteracao_id)
        {
            self.aplicadas.push(Aplicada {
                alteracao_id: alteracao_id.clone(),
                descricao: a.descricao.clone(),
            });
        }
        Ok(ok(&json!({
            "aplicado": a.alteracao_id.is_some(),
            "ja_estava_registrado": a.alteracao_id.is_some() && a.descricao.contains("já estava"),
            "descricao": a.descricao,
            "aviso": "fica a conferir até o banco provar; o usuário pode desfazer",
        })))
    }

    /// Desfaz UM pagamento informado. Sozinha só o que esta ordem informou, ou o que o usuário
    /// escolheu respondendo a uma pergunta; de outro autor, pergunta qual (as opções são os
    /// pagamentos da ocorrência).
    fn desfazer_pagamento(&mut self, args: &Value) -> Result<Saida, String> {
        let id = texto_do(args, "ocorrencia")?;
        if let Err(s) = self.conferir_ambiguidade(&id) {
            return Ok(s);
        }
        let atual = self
            .ferramentas
            .ocorrencia(&id, self.hoje)?
            .ok_or("não achei essa ocorrência no ciclo nem entre as atrasadas")?;
        if atual.pagamentos.is_empty() {
            return Err("essa ocorrência não tem pagamento informado para desfazer".to_owned());
        }
        let da_ordem: Vec<&PagamentoDoHub> = atual
            .pagamentos
            .iter()
            .filter(|p| p.ordem.as_deref() == Some(self.ordem.id.as_str()))
            .collect();
        let pedido = args
            .get("pagamento")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let alvo: Option<&PagamentoDoHub> = match pedido {
            Some(p) => Some(
                atual
                    .pagamentos
                    .iter()
                    .find(|x| x.id == p)
                    .ok_or("não achei esse pagamento entre os que valem na ocorrência (já foi desfeito, ou o `id` está errado: veja `ver_ocorrencia`)")?,
            ),
            None if da_ordem.len() == 1 => Some(da_ordem[0]),
            None => None,
        };
        let escolhido = alvo.is_some_and(|p| self.escolhida(&p.id));
        let permitido =
            alvo.is_some_and(|p| p.ordem.as_deref() == Some(self.ordem.id.as_str()) || escolhido);
        let (Some(alvo), true) = (alvo, permitido) else {
            return Ok(self.perguntar_qual_pagamento(&atual));
        };
        let a = self
            .ferramentas
            .desfazer_pagamento(&self.ordem.id, &id, &alvo.id, self.hoje)?;
        if let Some(alteracao_id) = &a.alteracao_id
            && !self
                .aplicadas
                .iter()
                .any(|x| &x.alteracao_id == alteracao_id)
        {
            self.aplicadas.push(Aplicada {
                alteracao_id: alteracao_id.clone(),
                descricao: a.descricao.clone(),
            });
        }
        Ok(ok(&json!({
            "aplicado": a.alteracao_id.is_some(),
            "descricao": a.descricao,
            "aviso": "o usuário pode desfazer o desfazer",
        })))
    }

    /// A pergunta "qual pagamento?": uma opção por pagamento da ocorrência (id = o do
    /// pagamento) e uma para deixar como está. Encerra a ordem.
    fn perguntar_qual_pagamento(&mut self, o: &OcorrenciaDoHub) -> Saida {
        let mut opcoes: Vec<Opcao> = o
            .pagamentos
            .iter()
            .take(5)
            .map(|p| Opcao {
                id: p.id.clone(),
                rotulo: format!(
                    "{} em {} ({})",
                    reais(p.valor),
                    dia(p.data),
                    p.origem.texto()
                ),
            })
            .collect();
        opcoes.push(Opcao {
            id: "nenhum".to_owned(),
            rotulo: "Deixar como está".to_owned(),
        });
        let numero = self.perguntas.len() + 1;
        self.perguntas.push(Pergunta {
            id: format!("{}-p{numero}", self.ordem.id),
            texto: format!(
                "Qual pagamento de {} você quer desfazer? Só desfaço sozinha o que eu mesma informei nesta ordem.",
                o.nome
            ),
            opcoes,
        });
        ok(&json!({
            "pergunta": "enviada",
            "aviso": "o pagamento não é desta ordem nem foi escolhido pelo usuário: nada foi desfeito; a ordem termina aqui e o usuário escolhe pelo celular",
        }))
    }

    fn vincular_documento(&mut self, args: &Value) -> Result<Saida, String> {
        let id = texto_do(args, "ocorrencia")?;
        let Some(doc) = &self.ordem.documento else {
            return Err("esta ordem não trouxe documento".to_owned());
        };
        if let Err(s) = self.conferir_ambiguidade(&id) {
            return Ok(s);
        }
        let nome = doc
            .campos
            .get("nome")
            .cloned()
            .unwrap_or_else(|| "Comprovante enviado pelo celular".to_owned());
        let quando = doc.campos.get("data").and_then(|d| Data::de_iso(d));
        let a = self.ferramentas.vincular_documento(
            &self.ordem.id,
            &id,
            &doc.sha256,
            &nome,
            quando,
            doc.campos.get("id_transacao").map(String::as_str),
        )?;
        if let Some(alteracao_id) = &a.alteracao_id
            && !self
                .aplicadas
                .iter()
                .any(|x| &x.alteracao_id == alteracao_id)
        {
            self.aplicadas.push(Aplicada {
                alteracao_id: alteracao_id.clone(),
                descricao: a.descricao.clone(),
            });
        }
        Ok(ok(&json!({
            "aplicado": a.alteracao_id.is_some(),
            "descricao": a.descricao,
        })))
    }

    // ------------------------------------------------------------------ propõe

    fn guardar_proposta(
        &mut self,
        proposta_id: String,
        descricao: String,
        sugeridos: Vec<String>,
        natureza: NaturezaDaProposta,
    ) {
        // A mesma proposta (mesma chave, mesmo id) chamada de novo na ordem não aparece duas
        // vezes na resposta.
        if self.propostas.iter().any(|p| p.proposta_id == proposta_id) {
            return;
        }
        self.propostas.push(PropostaDaOrdem {
            proposta_id,
            descricao,
            sugeridos,
            natureza,
        });
    }

    fn registrar_proposta(
        &mut self,
        proposta_id: String,
        descricao: String,
        sugeridos: Vec<String>,
    ) -> Saida {
        let saida = ok(&json!({
            "proposta": "gravada",
            "descricao": descricao,
            "sugeridos": sugeridos,
            "aviso": "nada vale até o usuário aprovar na Tela de propostas",
        }));
        self.guardar_proposta(
            proposta_id,
            descricao,
            sugeridos,
            NaturezaDaProposta::Individual,
        );
        saida
    }

    fn propor_conciliacao(&mut self, args: &Value) -> Result<Saida, String> {
        let id = texto_do(args, "ocorrencia")?;
        let alias = texto_do(args, "movimento")?;
        if let Err(s) = self.conferir_ambiguidade(&id) {
            return Ok(s);
        }
        let real = self
            .movimentos
            .get(&alias)
            .cloned()
            .ok_or("use o `id` curto de um candidato de `candidatos_de_conciliacao`")?;
        let p = self
            .ferramentas
            .propor_conciliacao(&self.ordem.id, &id, &real)?;
        Ok(self.registrar_proposta(p.proposta_id, p.descricao, Vec::new()))
    }

    fn sugeridos(&self, campos: &[(&str, Option<&str>)]) -> Vec<String> {
        campos
            .iter()
            .filter_map(|(nome, valor)| {
                valor
                    .filter(|v| !esta_no_texto(&self.texto_normalizado, v))
                    .map(|_| (*nome).to_owned())
            })
            .collect()
    }

    fn propor_avulso(&mut self, args: &Value) -> Result<Saida, String> {
        let nome = texto_do(args, "nome")?;
        let valor = centavos_do(args, "valor_centavos")?.ok_or("falta `valor_centavos`")?;
        let grupo = texto_do(args, "grupo")?;
        let centro = args
            .get("centro")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        let parecidos = self.ferramentas.buscar_compromisso(&nome, self.hoje)?;
        if let Some(a) = parecidos
            .iter()
            .find(|a: &&CompromissoAchado| a.similaridade >= 80 && a.ocorrencias.iter().any(aberta))
        {
            return Ok(Saida {
                texto: json!({
                    "erro": "já existe uma ocorrência aberta com esse nome: use `informar_pagamento` nela (ou `perguntar` se houver dúvida). Nada foi proposto.",
                    "ocorrencias": a.ocorrencias.iter().filter(|o| aberta(o)).map(ocorrencia_json).collect::<Vec<_>>(),
                })
                .to_string(),
                recusada: true,
            });
        }
        let sugeridos = self.sugeridos(&[("centro", centro.as_deref()), ("grupo", Some(&grupo))]);
        let novo = NovoAvulso {
            nome,
            valor,
            grupo,
            centro,
        };
        let p = self
            .ferramentas
            .propor_compromisso_avulso(&self.ordem.id, &novo, self.hoje)?;
        Ok(self.registrar_proposta(p.proposta_id, p.descricao, sugeridos))
    }

    fn propor_centro(&mut self, args: &Value) -> Result<Saida, String> {
        let id = texto_do(args, "ocorrencia")?;
        let centro = texto_do(args, "centro")?;
        if args.get("escopo").is_some() {
            return Err("não existe `escopo`: o centro muda só nesta ocorrência. Para valer dali em diante, o usuário edita o compromisso na janela. Nada foi proposto.".to_owned());
        }
        if let Err(s) = self.conferir_ambiguidade(&id) {
            return Ok(s);
        }
        let catalogo = self.ferramentas.catalogo()?;
        let Some(canonico) = catalogo
            .centros
            .iter()
            .find(|c| normalizar(c) == normalizar(&centro))
            .cloned()
        else {
            let mut proximos: Vec<(u8, &String)> = catalogo
                .centros
                .iter()
                .map(|c| (similaridade(&centro, c), c))
                .collect();
            proximos.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
            let proximos: Vec<&String> = proximos.into_iter().take(4).map(|(_, c)| c).collect();
            return Ok(Saida {
                texto: json!({
                    "erro": "esse centro não existe. Nada foi proposto. Chame `perguntar` com os centros mais próximos como opções (id = nome do centro).",
                    "mais_proximos": proximos,
                })
                .to_string(),
                recusada: false,
            });
        };
        let p = self
            .ferramentas
            .propor_mudanca_de_centro(&self.ordem.id, &id, &canonico)?;
        let sugeridos = self.sugeridos(&[("centro", Some(&canonico))]);
        Ok(self.registrar_proposta(p.proposta_id, p.descricao, sugeridos))
    }

    fn propor_pausa(&mut self, args: &Value) -> Result<Saida, String> {
        let compromisso = texto_do(args, "compromisso")?;
        // O mês dito sem ano é resolvido AQUI, em código (o mais próximo do mês do ciclo, ou de
        // hoje); o ano que a Rita passa de fato vale o dela.
        let desde = match mes_do_texto(&texto_do(args, "desde")?) {
            Some(mes) => resolver_mes_sem_ano(mes, mes_de_referencia(self.ordem.ciclo, self.hoje))
                .ok_or("`desde` deve ser um mês no formato AAAA-MM")?,
            None => competencia_do(args, "desde")?,
        };
        let ate = match args.get("ate") {
            None | Some(Value::Null) => None,
            Some(Value::String(t)) if t.trim().is_empty() => None,
            Some(_) => Some(competencia_do(args, "ate")?),
        };
        if ate.is_some_and(|a| a <= desde) {
            return Err(
                "`ate` é exclusivo e precisa ser um mês depois de `desde`. Nada foi proposto."
                    .to_owned(),
            );
        }
        // O motivo vai para o plano e para a Tela do celular: sem quebra de linha e nunca com CPF,
        // conta nem chave. Mascara ANTES de cortar em 200 (cortar primeiro poderia partir um CPF
        // ao meio e deixar um pedaço dele passar).
        let bruto = args
            .get("motivo")
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .ok_or("falta `motivo`")?;
        let uma_linha = bruto.replace(['\r', '\n'], " ");
        let motivo: String = mascarar(uma_linha.trim()).chars().take(200).collect();
        let p = self.ferramentas.propor_pausa(&PedidoDePausa {
            ordem_id: &self.ordem.id,
            compromisso: &compromisso,
            desde,
            ate,
            motivo: &motivo,
            ciclo: self.ordem.ciclo,
            hoje: self.hoje,
        })?;
        Ok(self.registrar_proposta(p.proposta_id, p.descricao, Vec::new()))
    }

    fn propor_retomada(&mut self, args: &Value) -> Result<Saida, String> {
        let compromisso = texto_do(args, "compromisso")?;
        let desde = competencia_do(args, "desde")?;
        let p = self.ferramentas.propor_retomada(&PedidoDeRetomada {
            ordem_id: &self.ordem.id,
            compromisso: &compromisso,
            desde,
            hoje: self.hoje,
        })?;
        Ok(self.registrar_proposta(p.proposta_id, p.descricao, Vec::new()))
    }

    fn propor_padrao(&mut self, args: &Value) -> Result<Saida, String> {
        let nome = texto_do(args, "nome")?;
        let descricao = texto_do(args, "descricao")?;
        let compromisso = args
            .get("compromisso")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|c| !c.is_empty());
        let pistas = self.pistas_do_documento();
        let p = self.ferramentas.propor_padrao(&PedidoDePadrao {
            ordem_id: &self.ordem.id,
            motivo: &self.ordem.texto,
            nome: &nome,
            descricao: &descricao,
            definicao: args.get("definicao"),
            compromisso,
            hoje: self.hoje,
            pistas: &pistas,
        })?;
        // Um rascunho não se aprova no celular: só quem ativa é o usuário, na janela.
        let saida = ok(&json!({
            "rascunho": "criado",
            "descricao": p.descricao,
            "aviso": "é só um rascunho: o usuário o ativa na janela. Nada vale ainda.",
        }));
        self.guardar_proposta(
            p.proposta_id,
            p.descricao,
            Vec::new(),
            NaturezaDaProposta::RascunhoDePadrao,
        );
        Ok(saida)
    }

    /// O que o documento da ordem diz do favorecido (nome e documento mascarado), para achar o
    /// CPF inteiro nos débitos. Só local: nada disto sai.
    fn pistas_do_documento(&self) -> Vec<PistaDoDocumento> {
        let Some(d) = &self.ordem.documento else {
            return Vec::new();
        };
        let campo = |nome: &str| {
            d.campos
                .get(nome)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let pista = PistaDoDocumento {
            favorecido: campo("favorecido"),
            documento_mascarado: campo("documento_favorecido"),
        };
        if pista.documento_mascarado.is_some() {
            vec![pista]
        } else {
            Vec::new()
        }
    }

    // ------------------------------------------------------------------ para trás

    /// O apelido de um débito: estável entre ordens (a resposta a uma pergunta, que é outra
    /// ordem, o reencontra), sem revelar o id do extrato.
    fn apelido(achado: &AchadoParaTras) -> String {
        let h = Sha256::digest(format!("{}|{}", achado.movimento, achado.ocorrencia).as_bytes());
        let hex: String = h.iter().take(3).map(|b| format!("{b:02x}")).collect();
        format!("m{hex}")
    }

    fn achado_json(alias: &str, a: &AchadoParaTras) -> Value {
        json!({
            "id": alias,
            "ocorrencia": a.ocorrencia,
            "competencia": a.competencia,
            "vencimento": a.vencimento.to_string(),
            "previsto_centavos": a.previsto.map(|p| p.0),
            "data": a.data.to_string(),
            "valor_centavos": a.valor.0,
            "favorecido": a.favorecido,
            "debitos_do_conjunto": a.debitos_do_conjunto,
            "motivo": a.motivo,
            "diferenca_centavos": a.diferenca.map(|d| d.0),
        })
    }

    fn procurar_para_tras(&mut self, args: &Value) -> Result<Saida, String> {
        let alvo = texto_do(args, "alvo")?;
        let pistas = self.pistas_do_documento();
        let busca = self
            .ferramentas
            .procurar_para_tras(&alvo, &pistas, self.hoje)?;
        self.achados.clear();
        let mut lista = |achados: &[AchadoParaTras], exata: bool, maximo: usize| {
            let mut saida = Vec::new();
            for a in achados.iter().take(maximo) {
                let alias = Self::apelido(a);
                saida.push(Self::achado_json(&alias, a));
                self.achados.insert(alias, (a.clone(), exata));
            }
            saida
        };
        let exatas = lista(&busca.exatas, true, MAXIMO_DE_EXATAS);
        let ambiguas = lista(&busca.ambiguas, false, MAXIMO_DE_AMBIGUAS);
        let omitidas = busca.exatas.len().saturating_sub(MAXIMO_DE_EXATAS)
            + busca.ambiguas.len().saturating_sub(MAXIMO_DE_AMBIGUAS);
        let mut v = json!({
            "compromisso": busca.compromisso,
            "ja_ligadas": busca.ja_ligadas,
            "exatas": exatas,
            "ambiguas": ambiguas,
            "omitidas": omitidas,
            "valores": "em centavos",
        });
        if busca.exatas.is_empty() && busca.ambiguas.is_empty() {
            v["aviso"] = json!(
                "não achei outros Pix desse favorecido para propor (ou o favorecido ainda não foi identificado: ele sai dos Pix já conciliados ao compromisso ou do comprovante)"
            );
        } else if !busca.ambiguas.is_empty() {
            v["ambiguidade"] = json!(
                "as `ambiguas` só entram em `propor_conciliacoes` depois que o usuário escolher: chame `perguntar` com uma opção por débito (id = o `id` curto, rótulo = data e valor)"
            );
        }
        Ok(ok(&v))
    }

    fn propor_conciliacoes(&mut self, args: &Value) -> Result<Saida, String> {
        let brutos = args
            .get("debitos")
            .and_then(Value::as_array)
            .ok_or("faltam os `debitos`")?;
        if brutos.is_empty() || brutos.len() > MAXIMO_DE_DEBITOS_POR_CHAMADA {
            return Err(format!(
                "`debitos` leva de 1 a {MAXIMO_DE_DEBITOS_POR_CHAMADA} ids"
            ));
        }
        if self.achados.is_empty() {
            return Err("chame `procurar_para_tras` antes: não há débitos para propor".to_owned());
        }
        let mut propostos: Vec<String> = Vec::new();
        let mut recusados: Vec<Value> = Vec::new();
        for bruto in brutos {
            let Some(alias) = bruto.as_str().map(str::trim) else {
                return Err("`debitos` é uma lista de ids em texto".to_owned());
            };
            let Some((achado, exata)) = self.achados.get(alias).cloned() else {
                recusados.push(json!({"id": alias, "erro": "id desconhecido: use os `id` de `procurar_para_tras`"}));
                continue;
            };
            if !exata && !self.escolhida(alias) {
                recusados.push(json!({
                    "id": alias,
                    "erro": "ambígua: o usuário ainda não a escolheu. Chame `perguntar` com uma opção por débito (id = este `id`)"
                }));
                continue;
            }
            match self
                .ferramentas
                .propor_conciliacao_de_debito(&self.ordem.id, &achado)
            {
                Ok(p) => {
                    let natureza = if exata {
                        NaturezaDaProposta::Exata
                    } else {
                        NaturezaDaProposta::Individual
                    };
                    propostos.push(p.descricao.clone());
                    self.guardar_proposta(p.proposta_id, p.descricao, Vec::new(), natureza);
                }
                Err(e) => recusados.push(json!({"id": alias, "erro": e})),
            }
        }
        Ok(ok(&json!({
            "propostas_gravadas": propostos.len(),
            "propostas": propostos,
            "recusadas": recusados,
            "aviso": "nada vale até o usuário aprovar na Tela de propostas: as exatas, juntas; as ambíguas, uma a uma",
        })))
    }

    // ------------------------------------------------------------------ pergunta

    fn perguntar(&mut self, args: &Value) -> Result<Saida, String> {
        let texto = texto_do(args, "texto")?;
        let brutas = args
            .get("opcoes")
            .and_then(Value::as_array)
            .ok_or("faltam as `opcoes`")?;
        if !(2..=6).contains(&brutas.len()) {
            return Err("a pergunta leva de duas a seis opções".to_owned());
        }
        let mut opcoes: Vec<Opcao> = Vec::new();
        for o in brutas {
            let id = texto_do(o, "id")?;
            let rotulo = texto_do(o, "rotulo")?;
            if opcoes.iter().any(|x| x.id == id) {
                return Err("as opções têm ids repetidos".to_owned());
            }
            opcoes.push(Opcao { id, rotulo });
        }
        let numero = self.perguntas.len() + 1;
        self.perguntas.push(Pergunta {
            id: format!("{}-p{numero}", self.ordem.id),
            texto,
            opcoes,
        });
        Ok(ok(&json!({
            "pergunta": "enviada",
            "aviso": "a ordem termina aqui; o usuário responde pelo celular",
        })))
    }
}
