//! As ferramentas dos vigias (spec 19 §3.4). As de escrita seguem as vizinhas: backup antes da
//! primeira, autor `mcp`. CPF/CNPJ e o resto do que identifica saem mascarados.

use sbf_planejamento::{Alteracao, Autor, Competencia, Resposta, Vigia, VigiasDoCompromisso};
use serde::Deserialize;
use serde_json::{Value, json};

use rmcp::schemars;

use crate::plano::Plano;

/// Os nomes das ferramentas dos vigias.
pub const FERRAMENTAS: [&str; 4] = [
    "vigias_rodar",
    "vigias_perguntas",
    "vigias_responder",
    "vigias_definir",
];

/// Os campos de texto livre ou de identidade que passam pela máscara. Ids e chaves de achado
/// ficam como estão: são o que se manda de volta.
const MASCARADOS: [&str; 7] = [
    "descricao",
    "contraparte",
    "contraparte_doc",
    "cnpj_do_comerciante",
    "favorecido",
    "doc",
    "nome",
];

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct PedidoDePerguntas {
    /// Traz também os vigias deste compromisso (o id de listar_compromissos).
    pub recorrente: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeResposta {
    /// O id da pergunta, de vigias_perguntas.
    pub pergunta: String,
    /// `{"tipo": "..."}` e os campos daquele tipo.
    pub resposta: Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PedidoDeDefinirVigias {
    /// O id do compromisso.
    pub recorrente: String,
    /// AAAA-MM a partir de quando a lista vale.
    pub desde: String,
    /// A lista inteira; ausente para parar de vigiar.
    pub vigias: Option<Vec<Value>>,
}

fn mascarar(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(mascarar),
        Value::Object(m) => {
            for (chave, x) in m {
                match x {
                    Value::String(s) if MASCARADOS.contains(&chave.as_str()) => {
                        // Só dígitos (o doc de um vigia) também é CPF/CNPJ.
                        *s = sbf_mascara::mascarar(s, sbf_mascara::Estilo::Rotulado);
                    }
                    x => mascarar(x),
                }
            }
        }
        _ => {}
    }
}

fn para_json(v: &impl serde::Serialize) -> Result<Value, String> {
    let mut v = serde_json::to_value(v).map_err(|_| "não montei a resposta".to_owned())?;
    mascarar(&mut v);
    Ok(v)
}

fn falha(e: sbf_planejamento::ErroDoPlanejamento) -> String {
    e.to_string()
}

/// O documento que voltou mascarado, num vigia que já existe, continua o de antes.
fn devolver_os_documentos(novos: &mut [Vigia], atuais: &[VigiasDoCompromisso]) {
    for vigia in novos {
        let antes = atuais
            .iter()
            .flat_map(|l| &l.vigias)
            .rfind(|a| a.id == vigia.id)
            .and_then(|a| a.procura.quem().doc.clone());
        let quem = match &mut vigia.procura {
            sbf_planejamento::Procura::Banco { quem, .. }
            | sbf_planejamento::Procura::Documento { quem, .. } => quem,
        };
        if quem.doc.as_deref().is_some_and(|d| d.starts_with('[')) {
            quem.doc = antes;
        }
    }
}

impl Plano {
    /// `vigias_rodar`.
    ///
    /// # Errors
    /// Backup que falhou ou planejamento que não abriu.
    pub fn vigias_rodar(&self) -> Result<Value, String> {
        self.escrever("vigias_rodar", |p, hoje| {
            para_json(&p.rodar_vigias(hoje).map_err(falha)?)
        })
    }

    /// `vigias_perguntas`.
    ///
    /// # Errors
    /// Planejamento que não abriu.
    pub fn vigias_perguntas(&self, a: &PedidoDePerguntas) -> Result<Value, String> {
        self.executar("vigias_perguntas", |p, hoje| {
            let mut v = json!({ "perguntas": para_json(&p.perguntas(hoje).map_err(falha)?)? });
            if let Some(rec) = &a.recorrente {
                v["vigias"] = para_json(&p.vigias(rec).map_err(falha)?)?;
            }
            Ok(v)
        })
    }

    /// `vigias_responder`.
    ///
    /// # Errors
    /// Resposta que não se entende, pergunta que não existe, backup que falhou.
    pub fn vigias_responder(&self, a: &PedidoDeResposta) -> Result<Value, String> {
        let resposta: Resposta = serde_json::from_value(a.resposta.clone())
            .map_err(|e| format!("resposta inválida: {e}"))?;
        self.escrever("vigias_responder", |p, hoje| {
            let recibo = p
                .responder(&a.pergunta, resposta, hoje, &Autor::Mcp)
                .map_err(falha)?;
            Ok(json!({ "alteracao_id": recibo.alteracao_id, "alvo": recibo.alvo }))
        })
    }

    /// `vigias_definir`.
    ///
    /// # Errors
    /// Competência ou vigia inválido, compromisso que não existe, backup que falhou.
    pub fn vigias_definir(&self, a: &PedidoDeDefinirVigias) -> Result<Value, String> {
        let desde = Competencia::de_texto(a.desde.trim())
            .ok_or_else(|| "desde deve ser AAAA-MM".to_owned())?;
        let vigias = a
            .vigias
            .as_ref()
            .map(|l| {
                l.iter()
                    .map(|v| serde_json::from_value::<Vigia>(v.clone()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()
            .map_err(|e| format!("vigia inválido: {e}"))?;
        self.escrever("vigias_definir", |p, _| {
            let mut vigias = vigias;
            if let Some(novos) = &mut vigias {
                devolver_os_documentos(novos, &p.vigias(&a.recorrente).map_err(falha)?);
            }
            let alteracao = Alteracao::DefinirVigias {
                recorrente: a.recorrente.clone(),
                desde,
                vigias,
            };
            let recibo = p.aplicar(alteracao, Autor::Mcp).map_err(falha)?;
            Ok(json!({
                "alteracao_id": recibo.alteracao_id,
                "vigias": para_json(&p.vigias(&a.recorrente).map_err(falha)?)?,
            }))
        })
    }
}
