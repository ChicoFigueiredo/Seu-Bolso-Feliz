//! Adaptador da API Messages da Anthropic para a conversa com ferramentas (spec 15, D12).
//!
//! O portão da bancada só põe `Authorization: Bearer` por conta própria; a API da Anthropic
//! pede a chave em `x-api-key`. A chave vem da [`FonteDaChave`], é lida a cada pedido e vai só
//! nesse cabeçalho, que o `Debug` do pedido do portão mostraria: por isso o pedido nunca é
//! impresso nem entra em erro aqui. (Quando a bancada ganhar cabeçalho de autorização
//! configurável, esta é a linha a trocar.)

use crate::conversa::{
    ChamadaDeFerramenta, Mensagem, NaturezaDoCusto, PedidoDeConversa, ProvedorDeConversa,
    RespostaDeConversa, custo_por_tokens,
};
use crate::ponte_http::{abrir_rede, executar, ler_endereco, mapear};
use crate::{Consumo, ErroDeIa, FonteDaChave, ResultadoDeIa};
use bancada_rede::{Pedido as PedidoHttp, Rede};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// O endereço da API.
pub const ENDERECO_DA_ANTHROPIC: &str = "https://api.anthropic.com/v1";
const VERSAO_DA_API: &str = "2023-06-01";

/// O esforço de raciocínio dos modelos da geração 5 (`output_config.effort`). Rotear uma ordem
/// com poucas ferramentas é trabalho de classificação: `low` mantém o raciocínio curto e o
/// pula na maioria dos pedidos simples. A configuração pode subir para `medium`.
const ESFORCO_PADRAO: &str = "low";

/// Tokens somados ao limite do chamador nos modelos da geração 5: o raciocínio conta no
/// `max_tokens`, e um limite pensado só para a resposta cortaria a resposta (`stop_reason`
/// `max_tokens`) antes do `tool_use`.
const MARGEM_DE_RACIOCINIO: u32 = 6000;

/// Quantas respostas com raciocínio a memória guarda (as mais antigas saem primeiro).
const MAXIMO_DE_RESPOSTAS_NA_MEMORIA: usize = 256;

/// Configuração do adaptador.
#[derive(Debug, Clone)]
pub struct ConfiguracaoAnthropic {
    pub endereco: String,
    pub modelo: String,
    pub prazo: Duration,
    /// Dezmilésimos de dólar por milhão de tokens (entrada, saída), para o custo estimado.
    /// `None`: tabela pelo nome do modelo.
    pub precos: Option<(u64, u64)>,
    /// `output_config.effort` (`low`, `medium`, `high`...). Só vai para os modelos da geração 5
    /// (os mais antigos recusam o campo); `None` deixa o padrão do modelo.
    pub esforco: Option<String>,
}

impl ConfiguracaoAnthropic {
    pub fn nova(modelo: impl Into<String>) -> Self {
        Self {
            endereco: ENDERECO_DA_ANTHROPIC.to_owned(),
            modelo: modelo.into(),
            prazo: Duration::from_secs(300),
            precos: None,
            esforco: Some(ESFORCO_PADRAO.to_owned()),
        }
    }
}

/// US$ por milhão de tokens, em dezmilésimos, pela família do modelo: o custo mostrado é uma
/// estimativa pela tabela de preços públicos, e a configuração pode trocá-la.
fn precos_do_modelo(modelo: &str) -> (u64, u64) {
    let m = modelo.to_ascii_lowercase();
    if m.contains("haiku") {
        (10_000, 50_000)
    } else if m.contains("opus") {
        (50_000, 250_000)
    } else {
        (30_000, 150_000)
    }
}

/// O provedor.
pub struct Anthropic {
    rede: Rede,
    config: ConfiguracaoAnthropic,
    base: String,
    fonte: Arc<dyn FonteDaChave>,
    memoria: MemoriaDeRaciocinio,
}

impl fmt::Debug for Anthropic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Anthropic")
            .field("modelo", &self.config.modelo)
            .finish_non_exhaustive()
    }
}

impl Anthropic {
    /// # Errors
    /// [`ErroDeIa::Indisponivel`] se o endereço não serve ou o portão não abre.
    pub fn novo(
        config: ConfiguracaoAnthropic,
        fonte: Arc<dyn FonteDaChave>,
    ) -> ResultadoDeIa<Self> {
        let endereco = ler_endereco(&config.endereco)?;
        // Sem `com_autorizacao`: a chave vai em `x-api-key`, não em `Authorization`.
        let rede = abrir_rede("anthropic", &endereco, None, config.prazo)?;
        Ok(Self {
            rede,
            base: endereco.base,
            config,
            fonte,
            memoria: MemoriaDeRaciocinio::default(),
        })
    }
}

/// `true` para os modelos da geração 5 (`claude-sonnet-5-5`, `claude-opus-5-5`...): raciocínio
/// adaptativo ligado por padrão, `effort` aceito e nenhum parâmetro de amostragem
/// (`temperature`, `top_p`, `top_k` diferentes do padrão dão 400).
fn modelo_da_geracao_5(modelo: &str) -> bool {
    let m = modelo.to_ascii_lowercase();
    let Some(resto) = m.strip_prefix("claude-") else {
        return false;
    };
    let mut partes = resto.splitn(2, '-');
    let familia = partes.next().unwrap_or("");
    let versao = partes.next().unwrap_or("");
    !familia.is_empty()
        && familia.chars().all(|c| c.is_ascii_alphabetic())
        && versao.starts_with('5')
}

/// Os blocos `thinking` (e `redacted_thinking`) de uma resposta, cada um com o número de blocos
/// de texto e de ferramenta que o precedem no turno (a posição de reenvio).
type BlocosDeRaciocinio = Vec<(usize, Value)>;

/// Os blocos de raciocínio que o modelo devolveu junto de chamadas de ferramenta. A API pede que
/// voltem **idênticos** (com a `signature`) e na mesma ordem quando o turno do assistente é
/// reenviado no laço de ferramentas; `Mensagem::Assistente` só guarda texto e chamadas, então os
/// blocos ficam aqui, achados pelo id das chamadas. O texto e os argumentos continuam vindo da
/// mensagem (já mascarados): só o raciocínio é reinserido.
#[derive(Default)]
struct MemoriaDeRaciocinio {
    respostas: Mutex<VecDeque<(Vec<String>, BlocosDeRaciocinio)>>,
}

impl MemoriaDeRaciocinio {
    fn guardar(&self, chamadas: &[ChamadaDeFerramenta], blocos: BlocosDeRaciocinio) {
        if blocos.is_empty() || chamadas.is_empty() {
            return;
        }
        let ids = chamadas.iter().map(|c| c.id.clone()).collect();
        if let Ok(mut r) = self.respostas.lock() {
            r.push_back((ids, blocos));
            while r.len() > MAXIMO_DE_RESPOSTAS_NA_MEMORIA {
                r.pop_front();
            }
        }
    }

    fn do_turno(&self, chamadas: &[ChamadaDeFerramenta]) -> BlocosDeRaciocinio {
        let Ok(r) = self.respostas.lock() else {
            return Vec::new();
        };
        r.iter()
            .rev()
            .find(|(ids, _)| chamadas.iter().any(|c| ids.contains(&c.id)))
            .map(|(_, b)| b.clone())
            .unwrap_or_default()
    }
}

fn bloco_de_raciocinio(b: &Value) -> bool {
    matches!(
        b.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking")
    )
}

fn raciocinio_da_resposta(v: &Value) -> BlocosDeRaciocinio {
    let mut achados = Vec::new();
    let (mut ha_texto, mut ferramentas) = (false, 0);
    for b in v
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if bloco_de_raciocinio(b) {
            achados.push((usize::from(ha_texto) + ferramentas, b.clone()));
        } else if b.get("type").and_then(Value::as_str) == Some("tool_use") {
            ferramentas += 1;
        } else if b.get("type").and_then(Value::as_str) == Some("text") {
            ha_texto = true;
        }
    }
    achados
}

fn corpo_do_pedido(
    modelo: &str,
    esforco: Option<&str>,
    p: &PedidoDeConversa,
    memoria: &MemoriaDeRaciocinio,
) -> Value {
    let mut sistema = Vec::new();
    let mut mensagens: Vec<Value> = Vec::new();
    for m in &p.mensagens {
        match m {
            Mensagem::Sistema(t) => sistema.push(t.clone()),
            Mensagem::Usuario(t) => mensagens.push(json!({"role": "user", "content": t})),
            Mensagem::Assistente { texto, chamadas } => {
                let mut blocos = Vec::new();
                if let Some(t) = texto.as_ref().filter(|t| !t.is_empty()) {
                    blocos.push(json!({"type": "text", "text": t}));
                }
                for c in chamadas {
                    blocos.push(json!({
                        "type": "tool_use", "id": c.id, "name": c.nome, "input": c.argumentos,
                    }));
                }
                for (k, (posicao, bloco)) in memoria.do_turno(chamadas).into_iter().enumerate() {
                    let onde = (posicao + k).min(blocos.len());
                    blocos.insert(onde, bloco);
                }
                if blocos.is_empty() {
                    blocos.push(json!({"type": "text", "text": "."}));
                }
                mensagens.push(json!({"role": "assistant", "content": blocos}));
            }
            Mensagem::Ferramenta { id, conteudo, .. } => {
                let bloco = json!({"type": "tool_result", "tool_use_id": id, "content": conteudo});
                // Resultados seguidos vão numa mensagem só (a API exige alternância).
                let anterior = mensagens.last_mut().filter(|a| {
                    a["role"] == "user"
                        && a["content"]
                            .as_array()
                            .is_some_and(|b| b.first().is_some_and(|x| x["type"] == "tool_result"))
                });
                match anterior {
                    Some(a) => {
                        if let Some(lista) = a["content"].as_array_mut() {
                            lista.push(bloco);
                        }
                    }
                    None => mensagens.push(json!({"role": "user", "content": [bloco]})),
                }
            }
        }
    }
    // Nenhum parâmetro de amostragem (`temperature`, `top_p`, `top_k`): os modelos da geração 5
    // respondem 400 a qualquer valor diferente do padrão.
    let geracao_5 = modelo_da_geracao_5(modelo);
    let max_tokens = if geracao_5 {
        p.max_tokens_saida.saturating_add(MARGEM_DE_RACIOCINIO)
    } else {
        p.max_tokens_saida
    };
    let mut corpo = json!({
        "model": modelo,
        "max_tokens": max_tokens,
        "messages": mensagens,
    });
    if let Some(e) = esforco.filter(|_| geracao_5) {
        // `thinking` fica de fora: omitido, o raciocínio é adaptativo (`disabled` e
        // `budget_tokens` dão 400 no Sonnet 5.5).
        corpo["output_config"] = json!({"effort": e});
    }
    if !sistema.is_empty() {
        corpo["system"] = json!(sistema.join("\n\n"));
    }
    if !p.ferramentas.is_empty() {
        corpo["tools"] = Value::Array(
            p.ferramentas
                .iter()
                .map(|f| {
                    json!({"name": f.nome, "description": f.descricao, "input_schema": f.parametros})
                })
                .collect(),
        );
    }
    corpo
}

pub(crate) fn interpretar(
    v: &Value,
    modelo_pedido: &str,
    precos: (u64, u64),
) -> ResultadoDeIa<RespostaDeConversa> {
    // Antes de ler o conteúdo: a recusa é uma resposta 200 com `stop_reason: "refusal"`, e vira
    // falha do provedor (quem chama passa ao próximo da cadeia). A categoria é um rótulo fixo
    // da API, nunca texto do pedido.
    let parada = v.get("stop_reason").and_then(Value::as_str);
    if parada == Some("refusal") {
        let categoria = v
            .get("stop_details")
            .and_then(|d| d.get("category"))
            .and_then(Value::as_str)
            .filter(|c| c.len() <= 40 && c.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or("sem categoria");
        return Err(ErroDeIa::Outro(format!(
            "a Anthropic recusou o pedido ({categoria})"
        )));
    }
    let blocos = v
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| ErroDeIa::RespostaInvalida("sem conteúdo na resposta".to_owned()))?;
    let mut texto = String::new();
    let mut chamadas = Vec::new();
    for b in blocos {
        match b.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = b.get("text").and_then(Value::as_str) {
                    texto.push_str(t);
                }
            }
            Some("tool_use") => {
                if let Some(nome) = b.get("name").and_then(Value::as_str) {
                    chamadas.push(ChamadaDeFerramenta {
                        id: b.get("id").and_then(Value::as_str).map_or_else(
                            || format!("chamada_{}", chamadas.len() + 1),
                            str::to_owned,
                        ),
                        nome: nome.to_owned(),
                        argumentos: b.get("input").cloned().unwrap_or_else(|| json!({})),
                    });
                }
            }
            _ => {}
        }
    }
    let uso = v.get("usage");
    let numero = |k: &str| {
        uso.and_then(|u| u.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let entrada = numero("input_tokens")
        + numero("cache_creation_input_tokens")
        + numero("cache_read_input_tokens");
    let saida = numero("output_tokens");
    let texto = texto.trim().to_owned();
    // O raciocínio conta no `max_tokens`: cortada, a resposta pode ter uma ferramenta pela
    // metade ou nada além do raciocínio. Texto sozinho, mesmo cortado, ainda serve.
    if parada == Some("max_tokens") && (!chamadas.is_empty() || texto.is_empty()) {
        return Err(ErroDeIa::RespostaInvalida(
            "resposta cortada pelo limite de tokens".to_owned(),
        ));
    }
    Ok(RespostaDeConversa {
        custo_ausente: false,
        texto: (!texto.is_empty()).then_some(texto),
        chamadas,
        consumo: Consumo {
            tokens_entrada: entrada,
            tokens_saida: saida,
            custo_dezmilesimos_usd: custo_por_tokens(entrada, saida, precos.0, precos.1),
            nominal: false,
        },
        modelo: v
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(modelo_pedido)
            .to_owned(),
    })
}

impl ProvedorDeConversa for Anthropic {
    fn nome(&self) -> String {
        "anthropic".to_owned()
    }

    fn modelo(&self) -> String {
        self.config.modelo.clone()
    }

    fn natureza_do_custo(&self) -> NaturezaDoCusto {
        NaturezaDoCusto::Real
    }

    fn endereco(&self) -> String {
        self.base.clone()
    }

    fn conversar(
        &self,
        pedido: &PedidoDeConversa,
        cancelar: &AtomicBool,
    ) -> ResultadoDeIa<RespostaDeConversa> {
        let chave = self
            .fonte
            .chave()
            .ok_or_else(|| ErroDeIa::Indisponivel("chave da Anthropic ausente".to_owned()))?;
        let corpo = corpo_do_pedido(
            &self.config.modelo,
            self.config.esforco.as_deref(),
            pedido,
            &self.memoria,
        );
        let bytes = serde_json::to_vec(&corpo)
            .map_err(|_| ErroDeIa::Outro("montar o pedido".to_owned()))?;
        let http = PedidoHttp::post(format!("{}/messages", self.base))
            .aceitar("application/json")
            // RISCO (fora do escopo desta frente: a bancada é outro repositório): o `Debug` do
            // `PedidoHttp` da bancada imprime os cabeçalhos, inclusive este `x-api-key`. Por isso
            // o pedido nunca é impresso, logado nem anexado a erro neste arquivo. A correção de
            // verdade é a bancada mascarar `x-api-key` (ou ganhar autorização configurável).
            .cabecalho("x-api-key", chave.expor())
            .cabecalho("anthropic-version", VERSAO_DA_API)
            .json(bytes)
            .prazo(self.config.prazo);
        drop(chave);
        let resposta = executar(&self.rede, http, cancelar)
            .map_err(|e| mapear(&self.rede, "Anthropic", &e))?;
        let v: Value = serde_json::from_slice(&resposta.corpo)
            .map_err(|_| ErroDeIa::Outro("resposta da Anthropic ilegível".to_owned()))?;
        let precos = self
            .config
            .precos
            .unwrap_or_else(|| precos_do_modelo(&self.config.modelo));
        let resposta = interpretar(&v, &self.config.modelo, precos)?;
        self.memoria
            .guardar(&resposta.chamadas, raciocinio_da_resposta(&v));
        Ok(resposta)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::conversa::DefinicaoDeFerramenta;

    #[test]
    fn o_corpo_separa_o_sistema_e_junta_os_resultados() {
        let p = PedidoDeConversa {
            mensagens: vec![
                Mensagem::Sistema("regras".into()),
                Mensagem::Usuario("pedido".into()),
                Mensagem::Assistente {
                    texto: Some("vou ver".into()),
                    chamadas: vec![
                        ChamadaDeFerramenta {
                            id: "a".into(),
                            nome: "ver_item".into(),
                            argumentos: json!({}),
                        },
                        ChamadaDeFerramenta {
                            id: "b".into(),
                            nome: "rastro_do_item".into(),
                            argumentos: json!({}),
                        },
                    ],
                },
                Mensagem::Ferramenta {
                    id: "a".into(),
                    nome: "ver_item".into(),
                    conteudo: "x".into(),
                },
                Mensagem::Ferramenta {
                    id: "b".into(),
                    nome: "rastro_do_item".into(),
                    conteudo: "y".into(),
                },
            ],
            ferramentas: vec![DefinicaoDeFerramenta {
                nome: "ver_item".into(),
                descricao: "d".into(),
                parametros: json!({"type": "object"}),
            }],
            max_tokens_saida: 400,
        };
        let c = corpo_do_pedido("m", None, &p, &MemoriaDeRaciocinio::default());
        assert_eq!(c["system"], "regras");
        assert_eq!(c["messages"].as_array().map(Vec::len), Some(3));
        assert_eq!(c["messages"][1]["content"][1]["type"], "tool_use");
        assert_eq!(
            c["messages"][2]["content"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(c["messages"][2]["content"][1]["tool_use_id"], "b");
        assert_eq!(c["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn interpreta_texto_chamadas_e_custo() {
        let v = json!({
            "model": "claude-x",
            "content": [
                {"type": "text", "text": "ok"},
                {"type": "tool_use", "id": "t1", "name": "ver_item", "input": {"pagina": 1}}
            ],
            "usage": {"input_tokens": 1_000_000, "output_tokens": 0}
        });
        let r = interpretar(&v, "m", (30_000, 150_000)).expect("resposta");
        assert_eq!(r.texto.as_deref(), Some("ok"));
        assert_eq!(r.chamadas[0].nome, "ver_item");
        assert_eq!(r.chamadas[0].argumentos, json!({"pagina": 1}));
        assert_eq!(r.consumo.custo_dezmilesimos_usd, 30_000);
    }

    fn pedido_simples(max: u32) -> PedidoDeConversa {
        PedidoDeConversa {
            mensagens: vec![Mensagem::Usuario("oi".into())],
            ferramentas: Vec::new(),
            max_tokens_saida: max,
        }
    }

    #[test]
    fn nunca_manda_parametro_de_amostragem() {
        for modelo in [
            "claude-sonnet-5-5",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-5",
        ] {
            let c = corpo_do_pedido(
                modelo,
                Some("low"),
                &pedido_simples(100),
                &MemoriaDeRaciocinio::default(),
            );
            for campo in ["temperature", "top_p", "top_k"] {
                assert!(c.get(campo).is_none(), "{modelo} mandou {campo}");
            }
        }
    }

    #[test]
    fn geracao_5_ganha_esforco_e_margem_e_os_antigos_ficam_como_eram() {
        let m = MemoriaDeRaciocinio::default();
        let c = corpo_do_pedido("claude-sonnet-5-5", Some("low"), &pedido_simples(2000), &m);
        assert_eq!(c["output_config"], json!({"effort": "low"}));
        assert_eq!(c["max_tokens"], 2000 + MARGEM_DE_RACIOCINIO);
        assert!(c.get("thinking").is_none(), "thinking fica omitido");
        for antigo in [
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-5",
            "claude-3-5-sonnet-latest",
        ] {
            let c = corpo_do_pedido(antigo, Some("low"), &pedido_simples(2000), &m);
            assert!(c.get("output_config").is_none(), "{antigo}");
            assert_eq!(c["max_tokens"], 2000, "{antigo}");
        }
    }

    #[test]
    fn reconhece_a_geracao_5() {
        assert!(modelo_da_geracao_5("claude-sonnet-5-5"));
        assert!(modelo_da_geracao_5("claude-opus-5-5"));
        assert!(modelo_da_geracao_5("claude-haiku-5-5"));
        assert!(!modelo_da_geracao_5("claude-sonnet-4-5"));
        assert!(!modelo_da_geracao_5("claude-3-5-sonnet-latest"));
        assert!(!modelo_da_geracao_5("claude-haiku-4-5-20251001"));
        assert!(!modelo_da_geracao_5("anthropic/claude-sonnet-4.5"));
    }

    #[test]
    fn recusa_vira_erro_com_a_categoria() {
        let v = json!({
            "content": [],
            "stop_reason": "refusal",
            "stop_details": {"category": "general_harms"},
            "usage": {"input_tokens": 1, "output_tokens": 0}
        });
        let e = interpretar(&v, "m", (1, 1)).expect_err("recusa");
        assert!(
            matches!(e, ErroDeIa::Outro(ref t) if t.contains("general_harms")),
            "{e:?}"
        );
    }

    #[test]
    fn corte_por_limite_de_tokens_e_erro_quando_ha_ferramenta_ou_nada_de_texto() {
        let cortada = json!({
            "content": [{"type": "thinking", "thinking": "", "signature": "s"}],
            "stop_reason": "max_tokens",
        });
        assert!(interpretar(&cortada, "m", (1, 1)).is_err());
        let so_texto = json!({
            "content": [{"type": "text", "text": "parcial"}],
            "stop_reason": "max_tokens",
        });
        assert!(interpretar(&so_texto, "m", (1, 1)).is_ok());
    }
}
