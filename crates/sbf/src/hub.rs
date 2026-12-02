//! `sbf hub`: a ponte com o Chico Hub (spec 18, ADR-023).
//!
//! ```text
//! sbf hub credencial [--apagar]   guarda (ou apaga) o client_id e o segredo M2M no chaveiro
//! sbf hub estado                  o que está ligado, a credencial e o estado da ponte
//! sbf hub manifesto               imprime o manifesto do plugin (para o registro no Hub)
//! ```
//!
//! A credencial vive no Chaveiro (`conexao:hub/client_id` e `conexao:hub/client_secret`), nunca em
//! `worker.json`. O segredo nunca vai a argv, log nem saída: `credencial` o lê sem eco. Quem liga
//! a ponte é `hub.ativo` em `worker.json`; o `sbf worker` a sobe numa thread própria.

use std::path::PathBuf;
use std::process::ExitCode;

use sbf_chaveiro::{Chaveiro, Segredo};
use sbf_hub::Credenciais;
use sbf_hub::manifesto::MANIFESTO;
use sbf_hub::plano::PlanoDoHub;
use sbf_worker::config::Config;
use sbf_worker::estado::{EstadoDoWorker, agora};
use sbf_worker::laco::PreparoDoHub;

/// O rótulo (sob `conexao:`) do `client_id` da credencial M2M.
pub const ROTULO_DO_CLIENT_ID: &str = "hub/client_id";
/// O rótulo (sob `conexao:`) do segredo da credencial M2M.
pub const ROTULO_DO_SEGREDO: &str = "hub/client_secret";

const USO: &str = "uso: sbf hub credencial [--apagar] | estado | manifesto";

fn ler(c: &Chaveiro, nome: &str) -> Option<String> {
    if !c.tem_segredo_de_conexao(nome) {
        return None;
    }
    let t = c.segredo_de_conexao(nome).ok()?.expor().trim().to_owned();
    (!t.is_empty()).then_some(t)
}

/// A credencial M2M guardada no Chaveiro, se está completa.
#[must_use]
pub fn credenciais_do_chaveiro(c: &Chaveiro) -> Option<Credenciais> {
    Some(Credenciais::novas(
        &ler(c, ROTULO_DO_CLIENT_ID)?,
        &ler(c, ROTULO_DO_SEGREDO)?,
    ))
}

/// **Ponto de injeção do plano.** O adaptador sobre o `sbf-planejamento` (que implementa
/// [`PlanoDoHub`]) entra aqui. Enquanto não existe, devolve `None` e a ponte não sobe: o worker
/// registra "plano do hub indisponível" e o estado diz o mesmo.
#[must_use]
pub fn plano_do_hub() -> Option<Box<dyn PlanoDoHub>> {
    None
}

/// O que o worker precisa para subir a ponte. Só abre o chaveiro quando o worker pede (`hub.ativo`).
#[must_use]
pub fn preparo() -> PreparoDoHub {
    PreparoDoHub {
        credenciais: Chaveiro::abrir_na_pasta_padrao()
            .ok()
            .and_then(|c| credenciais_do_chaveiro(&c)),
        plano: plano_do_hub(),
    }
}

fn pasta_de_dados() -> Result<PathBuf, String> {
    sbf_chaveiro::pasta_de_dados_do_app().map_err(|e| e.to_string())
}

fn cmd_credencial(args: &[String]) -> Result<(), String> {
    let chaveiro = Chaveiro::abrir_na_pasta_padrao().map_err(|e| format!("chaveiro: {e}"))?;
    if args.iter().any(|a| a == "--apagar") {
        for nome in [ROTULO_DO_CLIENT_ID, ROTULO_DO_SEGREDO] {
            chaveiro
                .apagar_segredo_de_conexao(nome)
                .map_err(|e| e.to_string())?;
        }
        println!("credencial do Chico Hub apagada do chaveiro.");
        return Ok(());
    }
    eprintln!(
        "Credencial M2M do plugin no Chico Hub (o segredo é mostrado uma vez, por scripts/hub/ligar-hub-sbf.sh)."
    );
    let id = crate::email::ler_linha("client_id: ")?;
    crate::email::eco(false);
    let segredo = crate::email::ler_linha("client_secret (não aparece): ");
    crate::email::eco(true);
    eprintln!();
    let segredo = segredo?;
    if id.is_empty() || segredo.is_empty() {
        return Err("client_id e client_secret são obrigatórios".to_owned());
    }
    chaveiro
        .guardar_segredo_de_conexao(ROTULO_DO_CLIENT_ID, Segredo::novo(id.as_str()))
        .map_err(|e| e.to_string())?;
    chaveiro
        .guardar_segredo_de_conexao(ROTULO_DO_SEGREDO, Segredo::novo(segredo.as_str()))
        .map_err(|e| e.to_string())?;
    println!("credencial do Chico Hub guardada no chaveiro.");
    Ok(())
}

/// As linhas de `sbf hub estado`: nada de segredo, só o que está ligado e o que a ponte diz.
fn linhas_do_estado(
    config: &Config,
    tem_credencial: bool,
    worker: Option<&EstadoDoWorker>,
    agora_s: u64,
) -> Vec<String> {
    let rodando = worker.filter(|e| e.rodando(agora_s));
    let ponte = match (config.hub.ativo, rodando) {
        (false, _) => "desligada (hub.ativo = false em worker.json)".to_owned(),
        (true, None) => "worker parado".to_owned(),
        (true, Some(e)) => e.hub.as_ref().map_or_else(
            || "sem estado ainda".to_owned(),
            |h| h.frase(i64::try_from(agora_s).unwrap_or(0) * 1000),
        ),
    };
    vec![
        format!("ativo: {}", if config.hub.ativo { "sim" } else { "não" }),
        format!("gateway: {}", config.hub.base),
        format!("plugin: {}", config.hub.plugin),
        format!(
            "credencial no chaveiro: {}",
            if tem_credencial {
                "sim"
            } else {
                "não (rode `sbf hub credencial`)"
            }
        ),
        format!("ponte: {ponte}"),
    ]
}

fn cmd_estado() -> Result<(), String> {
    let pasta = pasta_de_dados()?;
    let config = Config::carregar(&pasta.join("worker.json")).map_err(|e| e.to_string())?;
    let tem = Chaveiro::abrir_na_pasta_padrao()
        .ok()
        .is_some_and(|c| credenciais_do_chaveiro(&c).is_some());
    let worker = EstadoDoWorker::ler(&pasta.join("worker-estado.json"));
    for l in linhas_do_estado(&config, tem, worker.as_ref(), agora()) {
        println!("{l}");
    }
    Ok(())
}

/// `sbf hub ...`.
pub fn rodar(args: &[String]) -> ExitCode {
    let r = match args.first().map(String::as_str) {
        Some("credencial") => cmd_credencial(&args[1..]),
        Some("estado") => cmd_estado(),
        Some("manifesto") => {
            print!("{MANIFESTO}");
            Ok(())
        }
        _ => Err(USO.to_owned()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sbf hub: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_hub::EstadoDaPonte;

    #[test]
    fn o_manifesto_impresso_e_o_do_plugin() {
        let m: serde_json::Value = serde_json::from_str(MANIFESTO).unwrap();
        assert_eq!(m["id"], "br.chico.seu-bolso-feliz");
        assert_eq!(m["homeScreen"], "falta-pagar");
    }

    #[test]
    fn o_plano_ainda_nao_esta_injetado() {
        assert!(plano_do_hub().is_none());
    }

    #[test]
    fn estado_desligado_diz_como_ligar_e_nao_mostra_segredo() {
        let l = linhas_do_estado(&Config::default(), false, None, 1_000);
        assert_eq!(l[0], "ativo: não");
        assert!(l[3].contains("sbf hub credencial"));
        assert!(l[4].starts_with("ponte: desligada"));
        assert!(!l.join("\n").to_lowercase().contains("secret"));
    }

    #[test]
    fn estado_ligado_mostra_o_que_a_ponte_diz() {
        let mut config = Config::default();
        config.hub.ativo = true;
        let agora_s = 1_796_139_000;
        let e = EstadoDoWorker {
            pid: std::process::id(),
            atualizado_em: agora_s,
            hub: Some(EstadoDaPonte::Desconectada {
                motivo: "credencial recusada".to_owned(),
            }),
            ..EstadoDoWorker::default()
        };
        let l = linhas_do_estado(&config, true, Some(&e), agora_s);
        assert_eq!(l[0], "ativo: sim");
        assert_eq!(l[4], "ponte: desconectada: credencial recusada");
        let parado = linhas_do_estado(&config, true, None, agora_s);
        assert_eq!(parado[4], "ponte: worker parado");
    }
}
