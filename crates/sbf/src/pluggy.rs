//! `sbf pluggy`: a Pluggy (Open Finance) como fonte do inventário, só leitura, mais a cola com
//! o worker.
//!
//! ```text
//! sbf pluggy credencial                        lê o client id e o secret da entrada padrão
//! sbf pluggy coletar --inventario <cofre> [--desde AAAA-MM-DD] [--simular]
//! sbf pluggy converter --inventario <cofre> [--simular]   sem rede: corrige pelos brutos o
//!                                              que foi gravado em moeda estrangeira
//! sbf pluggy estado [--inventario <cofre>]     conexões, credencial e última coleta
//! ```
//!
//! As credenciais vêm do chaveiro e, na falta, de `PLUGGY_CLIENT_ID` e `PLUGGY_CLIENT_SECRET`.
//! Nunca passam por argumento, log ou mensagem de erro.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use sbf_chaveiro::Chaveiro;
use sbf_pluggy::api::{ApiHttp, BASE};
use sbf_pluggy::coleta::{Opcoes, Resumo, coletar, converter_pelos_brutos};
use sbf_pluggy::config::Config;
use sbf_pluggy::credenciais::Credenciais;
use sbf_pluggy::{Erro, Resultado, gravar};
use sbf_worker::laco::{ColetorDePluggy, Dados, ResumoDaPluggy};
use sbf_worker::registro::Falha;

const USO: &str = "uso: sbf pluggy credencial | coletar --inventario <pasta-do-cofre> [--desde AAAA-MM-DD] [--simular] | converter --inventario <pasta-do-cofre> [--simular] | estado [--inventario <pasta-do-cofre>]";

fn pasta_de_dados(cofre: Option<&Path>) -> Resultado<PathBuf> {
    let pasta =
        sbf_chaveiro::pasta_de_dados_do_app().map_err(|e| Erro::Configuracao(e.to_string()))?;
    if let Some(c) = cofre {
        sbf_chaveiro::garantir_fora_do_cofre(&pasta, c)
            .map_err(|e| Erro::Configuracao(e.to_string()))?;
    }
    Ok(pasta)
}

fn credenciais() -> Resultado<Credenciais> {
    let chaveiro = Chaveiro::abrir_na_pasta_padrao().ok();
    Credenciais::resolver(chaveiro.as_ref(), &|n| std::env::var(n).ok())
}

/// Coleta já as conexões de `pluggy.json` para o `cofre`.
///
/// # Errors
/// Sem credencial, sem conexão, rede, banco ou disco.
pub fn coletar_agora(cofre: &Path, opcoes: &Opcoes, cancelar: &AtomicBool) -> Resultado<Resumo> {
    let pasta = pasta_de_dados(Some(cofre))?;
    let api = ApiHttp::nova(BASE, credenciais()?)?;
    coletar(
        &api,
        cofre,
        &pasta,
        &sbf_inventario::visao_geral::hoje_iso(),
        opcoes,
        cancelar,
    )
}

/// O coletor do worker.
pub struct PluggyReal {
    pub dados: Dados,
}

impl ColetorDePluggy for PluggyReal {
    fn coletar(&mut self, cancelar: &AtomicBool) -> Result<Option<ResumoDaPluggy>, Falha> {
        let config = Config::carregar_ou_semear(&self.dados.pasta, &self.dados.cofre)
            .map_err(|e| falha_de(&e))?;
        if config.itens.is_empty() {
            return Ok(None);
        }
        let r = coletar_agora(&self.dados.cofre, &Opcoes::default(), cancelar)
            .map_err(|e| falha_de(&e))?;
        Ok(Some(ResumoDaPluggy {
            transacoes: r.transacoes,
            novas: r.contagem.novos,
            faturas: r.contagem.faturas,
            parcial: r.conexoes_com_erro > 0,
            contas: r.contas.into_iter().map(|c| (c.nome, c.dado_ate)).collect(),
        }))
    }

    fn marca_da_credencial(&mut self) -> String {
        credenciais().map(|c| c.marca()).unwrap_or_default()
    }
}

fn falha_de(e: &Erro) -> Falha {
    match e {
        Erro::SemCredenciais | Erro::Autorizacao => Falha::Autorizacao,
        Erro::Banco(_) => Falha::Banco,
        Erro::Disco(_) => Falha::Disco,
        Erro::Rede(_) | Erro::Api { .. } | Erro::Resposta(_) | Erro::Prazo => Falha::Externo,
        Erro::Configuracao(_) | Erro::Cancelado => Falha::Outra,
    }
}

fn valor<'a>(args: &'a [String], nome: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == nome)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn guardar_credencial() -> Resultado<()> {
    // Da entrada padrão, nunca de argumento: não fica no histórico nem na lista de processos.
    let linha = |pergunta: &str| -> Resultado<zeroize::Zeroizing<String>> {
        eprintln!("{pergunta}");
        let mut l = zeroize::Zeroizing::new(String::new());
        std::io::stdin().read_line(&mut l)?;
        Ok(l)
    };
    let id = linha("client id da Pluggy:")?;
    let segredo = linha("client secret da Pluggy (aparece na tela):")?;
    let chaveiro =
        Chaveiro::abrir_na_pasta_padrao().map_err(|e| Erro::Configuracao(e.to_string()))?;
    Credenciais::novas(&id, &segredo).guardar(&chaveiro)?;
    println!("credencial guardada no chaveiro.");
    Ok(())
}

fn coletar_na_linha_de_comando(args: &[String]) -> Result<(), String> {
    let cofre = valor(args, "--inventario").ok_or(USO)?;
    let opcoes = Opcoes {
        desde: valor(args, "--desde").map(str::to_owned),
        simular: args.iter().any(|a| a == "--simular"),
        ..Opcoes::default()
    };
    let r = coletar_agora(Path::new(cofre), &opcoes, &AtomicBool::new(false))
        .map_err(|e| e.to_string())?;
    println!("{}", texto_do_resumo(&r));
    Ok(())
}

/// Só contagens: nada de nome, valor ou id.
fn texto_do_resumo(r: &Resumo) -> String {
    let mut t = format!(
        "pluggy de {} a {}: {} contas, {} transações, {} novas, {} repetidas, {} faturas, {} parcelas, {} reclassificadas, {} sem data ou valor",
        r.desde,
        r.hoje,
        r.contas.len(),
        r.transacoes,
        r.contagem.novos,
        r.contagem.repetidos,
        r.contagem.faturas,
        r.contagem.parcelas,
        r.contagem.classificados,
        r.erros,
    );
    if r.contagem.convertidos > 0 {
        t.push_str(&format!(
            ", {} convertidas para a moeda da conta",
            r.contagem.convertidos
        ));
    }
    if r.a_espera > 0 {
        t.push_str(&format!("; {} à espera da conversão", r.a_espera));
    }
    if r.conexoes_com_erro > 0 {
        t.push_str(&format!("; {} conexão(ões) com erro", r.conexoes_com_erro));
    }
    if r.simulado {
        t.push_str("\n--simular: nada gravado");
    }
    t
}

fn converter(args: &[String]) -> Result<(), String> {
    let cofre = valor(args, "--inventario").ok_or(USO)?;
    let simular = args.iter().any(|a| a == "--simular");
    let n = converter_pelos_brutos(Path::new(cofre), simular).map_err(|e| e.to_string())?;
    println!("{n} registros passam a valer na moeda da conta");
    if simular {
        println!("--simular: nada gravado");
    }
    Ok(())
}

fn estado(args: &[String]) -> Result<(), String> {
    let cofre = valor(args, "--inventario").map(Path::new);
    let pasta = pasta_de_dados(cofre).map_err(|e| e.to_string())?;
    let config = match cofre {
        Some(c) => Config::carregar(&pasta, c, false),
        None => Config::carregar(&pasta, Path::new(""), false),
    }
    .map_err(|e| e.to_string())?;
    println!("conexões: {}", config.itens.len());
    println!(
        "credencial: {}",
        if credenciais().is_ok() { "ok" } else { "falta" }
    );
    if let Some(c) = cofre {
        let ultima = gravar::abrir(c)
            .and_then(|x| gravar::ultima_coleta_boa(&x))
            .map_err(|e| e.to_string())?;
        println!(
            "última coleta inteira: {}",
            ultima.as_deref().unwrap_or("nunca")
        );
    }
    for (id, f) in sbf_worker::estado::fontes(&pasta) {
        if id == "pluggy" || id.starts_with("pluggy:") {
            let erro = f
                .ultimo_erro
                .map(|e| format!(", erro={e} ({}x)", f.falhas_seguidas))
                .unwrap_or_default();
            let ate = f
                .dado_ate
                .and_then(|s| u64::try_from(s).ok())
                .map(|s| {
                    sbf_coleta::pastas::iso_de(
                        std::time::UNIX_EPOCH + std::time::Duration::from_secs(s),
                    )
                })
                .unwrap_or_else(|| "?".to_owned());
            println!("{id}: dado até {ate}{erro}");
        }
    }
    Ok(())
}

/// `sbf pluggy ...`.
pub fn rodar(args: &[String]) -> ExitCode {
    let resto = args.get(1..).unwrap_or(&[]);
    let r = match args.first().map(String::as_str) {
        Some("credencial") => guardar_credencial().map_err(|e| e.to_string()),
        Some("coletar") => coletar_na_linha_de_comando(resto),
        Some("converter") => converter(resto),
        Some("estado") => estado(resto),
        _ => {
            eprintln!("{USO}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sbf pluggy: {e}");
            ExitCode::FAILURE
        }
    }
}
