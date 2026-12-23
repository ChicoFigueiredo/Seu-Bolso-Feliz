//! O passo inteiro: conexões → contas → transações, faturas, empréstimos e investimentos;
//! o bruto no cofre; os registros no inventário.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Days, NaiveDate};
use serde::Deserialize as _;
use serde_json::{Value, json};

use crate::api::{Api, extrair_cursor};
use crate::bruto::{self, Bruto};
use crate::classificar::Titular;
use crate::config::Config;
use crate::gravar::{self, Contagem, Lote};
use crate::mapa::{self, Conta};
use crate::{Erro, Resultado};

/// Quantos dias a primeira coleta busca.
const PRIMEIRA_JANELA: u64 = 90;
/// Quantos dias antes da última coleta boa a seguinte recomeça.
const FOLGA: u64 = 10;
/// O prazo de uma coleta.
pub const PRAZO_PADRAO: Duration = Duration::from_secs(10 * 60);

/// Como coletar.
#[derive(Debug, Clone)]
pub struct Opcoes {
    /// `AAAA-MM-DD`; sem ela, a janela incremental.
    pub desde: Option<String>,
    /// Lê a API e calcula, sem gravar nada (nem o bruto).
    pub simular: bool,
    pub prazo: Duration,
}

impl Default for Opcoes {
    fn default() -> Self {
        Self {
            desde: None,
            simular: false,
            prazo: PRAZO_PADRAO,
        }
    }
}

/// Uma conta vista, com a data até onde o banco a atualizou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContaColetada {
    pub nome: String,
    /// Segundos desde 1970: o `lastUpdatedAt` da conexão.
    pub dado_ate: Option<i64>,
}

/// O resultado.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resumo {
    pub desde: String,
    pub hoje: String,
    pub contas: Vec<ContaColetada>,
    pub transacoes: u64,
    pub contagem: Contagem,
    /// Transações sem data ou valor.
    pub erros: u64,
    /// Em moeda estrangeira e ainda sem conversão: ficaram de fora.
    pub a_espera: u64,
    /// Conexões que falharam (ou ficaram pela metade).
    pub conexoes_com_erro: u64,
    pub simulado: bool,
}

struct Rede<'a> {
    api: &'a dyn Api,
    ate: Instant,
    cancelar: &'a AtomicBool,
}

impl Rede<'_> {
    fn pegar(&self, caminho: &str, parametros: &[(&str, &str)]) -> Resultado<Value> {
        if self.cancelar.load(Ordering::Relaxed) {
            return Err(Erro::Cancelado);
        }
        if Instant::now() >= self.ate {
            return Err(Erro::Prazo);
        }
        self.api.pegar(caminho, parametros)
    }

    fn lista(&self, caminho: &str, parametros: &[(&str, &str)]) -> Resultado<Vec<Value>> {
        let mut r = self.pegar(caminho, parametros)?;
        match r.get_mut("results").map(Value::take) {
            Some(Value::Array(a)) => Ok(a),
            _ => Err(Erro::Resposta(caminho.to_owned())),
        }
    }
}

/// O que veio das conexões.
#[derive(Default)]
struct Vindo {
    bruto: Bruto,
    contas: Vec<(Conta, Option<i64>)>,
    /// Índice em `contas` e o objeto.
    transacoes: Vec<(usize, Value)>,
    faturas: Vec<(usize, Value)>,
}

/// O objeto com a conta junto, como o bruto sempre guardou.
fn com_conta(mut v: Value, conta: &Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.insert("_conta".to_owned(), conta.clone());
    }
    v
}

/// Um recurso opcional: a falta dele não derruba a conexão.
fn opcional(
    rede: &Rede<'_>,
    caminho: &str,
    chave: &str,
    valor: &str,
) -> Resultado<Result<Vec<Value>, Value>> {
    match rede.lista(caminho, &[(chave, valor)]) {
        Ok(l) => Ok(Ok(l)),
        Err(Erro::Api { status, .. }) => Ok(Err(json!(format!("indisponível ({status})")))),
        Err(e) => Err(e),
    }
}

fn coletar_conexao(
    rede: &Rede<'_>,
    item: &str,
    desde: &str,
    hoje: &str,
    v: &mut Vindo,
) -> Resultado<()> {
    let conexao = rede.pegar(&format!("/items/{item}"), &[])?;
    let dado_ate = conexao["lastUpdatedAt"]
        .as_str()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|d| d.timestamp());
    for bruta in rede.lista("/accounts", &[("itemId", item)])? {
        let conta =
            Conta::deserialize(&bruta).map_err(|_| Erro::Resposta("/accounts".to_owned()))?;
        let i = v.contas.len();
        v.bruto.contas.push(bruta.clone());
        v.contas.push((conta.clone(), dado_ate));
        let mut cursor: Option<String> = None;
        loop {
            let mut parametros = vec![
                ("accountId", conta.id.as_str()),
                ("dateFrom", desde),
                ("dateTo", hoje),
            ];
            if let Some(c) = &cursor {
                parametros.push(("after", c));
            }
            let mut pagina = rede.pegar("/v2/transactions", &parametros)?;
            let Some(Value::Array(linhas)) = pagina.get_mut("results").map(Value::take) else {
                return Err(Erro::Resposta("/v2/transactions".to_owned()));
            };
            for t in linhas {
                v.bruto.transacoes.push(com_conta(t.clone(), &bruta));
                v.transacoes.push((i, t));
            }
            let proximo = extrair_cursor(pagina["next"].as_str());
            if proximo.is_none() || proximo == cursor {
                break;
            }
            cursor = proximo;
        }
        if conta.cartao() {
            match opcional(rede, "/bills", "accountId", &conta.id)? {
                Ok(faturas) => {
                    for f in faturas {
                        v.bruto.faturas.push(com_conta(f.clone(), &bruta));
                        v.faturas.push((i, f));
                    }
                }
                Err(motivo) => {
                    v.bruto.extras.insert(format!("bills:{}", conta.id), motivo);
                }
            }
        }
    }
    for recurso in ["loans", "investments"] {
        let valor = match opcional(rede, &format!("/{recurso}"), "itemId", item)? {
            Ok(l) => Value::Array(l),
            Err(motivo) => motivo,
        };
        v.bruto.extras.insert(format!("{recurso}:{item}"), valor);
    }
    Ok(())
}

fn dia_antes(dia: &str, quantos: u64) -> Option<String> {
    let d = NaiveDate::parse_from_str(dia, "%Y-%m-%d").ok()?;
    Some(
        d.checked_sub_days(Days::new(quantos))?
            .format("%Y-%m-%d")
            .to_string(),
    )
}

fn janela(opcoes: &Opcoes, ultima_boa: Option<&str>, hoje: &str) -> Resultado<String> {
    if let Some(d) = &opcoes.desde {
        return NaiveDate::parse_from_str(d, "%Y-%m-%d")
            .map(|_| d.clone())
            .map_err(|_| Erro::Configuracao("use a data como AAAA-MM-DD".to_owned()));
    }
    ultima_boa
        .and_then(|d| dia_antes(d, FOLGA))
        .or_else(|| dia_antes(hoje, PRIMEIRA_JANELA))
        .ok_or_else(|| Erro::Configuracao("data de hoje inválida".to_owned()))
}

/// Sem rede: relê os brutos do cofre e corrige o que foi gravado em moeda estrangeira.
/// Devolve quantos registros mudaram (ou mudariam, com `simular`).
///
/// # Errors
/// Banco.
pub fn converter_pelos_brutos(cofre: &Path, simular: bool) -> Resultado<u64> {
    let registros: Vec<mapa::Registro> = bruto::transacoes_guardadas(cofre)
        .iter()
        .filter_map(|t| {
            // Cada linha do bruto traz a conta junto.
            let conta = Conta::deserialize(&t["_conta"]).ok()?;
            mapa::registro_da_transacao(t, &conta)
        })
        .collect();
    gravar::corrigir_moeda(&mut gravar::abrir(cofre)?, &registros, simular)
}

/// Coleta todas as conexões de `pluggy.json` (em `pasta`) para o `cofre`. `hoje` é a data
/// local, `AAAA-MM-DD`.
///
/// # Errors
/// Credencial recusada, nenhuma conexão que respondesse, banco ou disco.
pub fn coletar(
    api: &dyn Api,
    cofre: &Path,
    pasta: &Path,
    hoje: &str,
    opcoes: &Opcoes,
    cancelar: &AtomicBool,
) -> Resultado<Resumo> {
    // Simular não grava nem a configuração.
    let config = Config::carregar(pasta, cofre, !opcoes.simular)?;
    if config.itens.is_empty() {
        return Err(Erro::Configuracao(
            "nenhuma conexão: preencha `itens` no pluggy.json".to_owned(),
        ));
    }
    let mut conexao = gravar::abrir(cofre)?;
    let desde = janela(
        opcoes,
        gravar::ultima_coleta_boa(&conexao)?.as_deref(),
        hoje,
    )?;
    let rede = Rede {
        api,
        ate: Instant::now() + opcoes.prazo,
        cancelar,
    };
    let mut v = Vindo::default();
    let mut falhas = 0_u64;
    let mut inteiras = 0_u64;
    let mut ultimo_erro = None;
    for item in &config.itens {
        match coletar_conexao(&rede, item, &desde, hoje, &mut v) {
            Ok(()) => inteiras += 1,
            Err(e @ Erro::Autorizacao) => return Err(e),
            Err(e) => {
                falhas += 1;
                let parar = matches!(e, Erro::Prazo | Erro::Cancelado);
                ultimo_erro = Some(e);
                if parar {
                    break;
                }
            }
        }
    }
    if inteiras == 0
        && v.transacoes.is_empty()
        && let Some(e) = ultimo_erro
    {
        return Err(e);
    }

    let mut registros = Vec::new();
    let mut erros = 0_u64;
    let mut a_espera = 0_u64;
    for (i, t) in &v.transacoes {
        match mapa::registro_da_transacao(t, &v.contas[*i].0) {
            Some(r) => registros.push(r),
            None if mapa::espera_conversao(t, &v.contas[*i].0) => a_espera += 1,
            None => erros += 1,
        }
    }
    let faturas: Vec<mapa::Fatura> = v
        .faturas
        .iter()
        .filter_map(|(i, f)| mapa::fatura(f, &v.contas[*i].0))
        .collect();
    let mut titular = Titular::novo(
        &config.titular,
        v.contas.iter().filter_map(|(c, _)| c.owner.as_deref()),
    )
    .map_err(Erro::Configuracao)?;
    let guardado = if opcoes.simular {
        None
    } else {
        Some(bruto::guardar(cofre, hoje, &v.bruto)?)
    };
    let contagem = gravar::gravar(
        &mut conexao,
        &Lote {
            registros: &registros,
            faturas: &faturas,
            erros,
            desde: &desde,
            hoje,
            interrompida: falhas > 0,
            pasta: guardado.as_deref(),
        },
        &mut titular,
        opcoes.simular,
    )?;
    Ok(Resumo {
        desde,
        hoje: hoje.to_owned(),
        contas: v
            .contas
            .iter()
            .map(|(c, ate)| ContaColetada {
                nome: c.nome_de_exibicao(),
                dado_ate: *ate,
            })
            .collect(),
        transacoes: v.transacoes.len() as u64,
        contagem,
        erros,
        a_espera,
        conexoes_com_erro: falhas,
        simulado: opcoes.simular,
    })
}
