//! Os vigias ligados ao mundo real (spec 19 §3): as fontes que o planejamento olha, a rodada
//! do worker e o `sbf vigias`.
//!
//! ```text
//! sbf vigias rodar     --inventario <cofre> [--simular]
//! sbf vigias propor    --inventario <cofre> [--simular]
//! sbf vigias perguntas --inventario <cofre>
//! sbf vigias luzes     --inventario <cofre>
//! ```
//!
//! `--simular`, `perguntas` e `luzes` trabalham numa cópia temporária do planejamento: nada no
//! cofre muda. A saída, com nomes de compromisso e valores, vai só para o terminal.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rusqlite::{Connection, OpenFlags};
use sbf_planejamento::{
    Achado, Banco, Ciclo, ColetaDaFonte, Data, DiaDeCorte, Filtro, FonteDeColetas, LuzDaProva,
    Motivo, Periodo, Planejamento as _, PlanejamentoSqlite,
};
use sbf_reconhecimento::documentos_achados::DocumentosDoCofre;
use sbf_worker::laco::{ResumoDosVigias, RodadaDosVigias};
use sbf_worker::registro::Falha;

use crate::planejamento::reais;

/// Até quando cada fonte trouxe dado, do `worker-estado.json` da pasta de dados. A conta da
/// Pluggy (`pluggy:<nome>`) é a conta do extrato, com o mesmo nome do `conta_provavel`.
struct Coletas {
    pasta: PathBuf,
}

impl FonteDeColetas for Coletas {
    fn coletas(&self) -> Vec<ColetaDaFonte> {
        sbf_worker::estado::fontes(&self.pasta)
            .into_iter()
            .map(|(fonte, f)| ColetaDaFonte {
                conta_do_extrato: fonte.strip_prefix("pluggy:").map(str::to_owned),
                fonte,
                dado_ate: f.dado_ate,
                erro: f.ultimo_erro,
            })
            .collect()
    }
}

/// A rodada dos vigias do worker. Só roda num planejamento que já tem os vigias (versão 14
/// ou acima): quem migra é a janela ou a linha de comando, nunca este passo.
pub struct VigiasReais {
    pub cofre: PathBuf,
}

/// A versão do planejamento que trouxe os vigias.
const VERSAO_DOS_VIGIAS: u32 = 14;

impl RodadaDosVigias for VigiasReais {
    fn rodar(&mut self) -> Result<Option<ResumoDosVigias>, Falha> {
        let arquivo = self.cofre.join("planejamento.sqlite");
        if !arquivo.is_file() || versao_do_planejamento(&arquivo)? < VERSAO_DOS_VIGIAS {
            return Ok(None);
        }
        let mut s = abrir(&arquivo, &self.cofre).map_err(|_| Falha::Banco)?;
        let r = s
            .rodar_vigias(Data::hoje_em_sao_paulo())
            .map_err(|_| Falha::Banco)?;
        let mut compromissos: Vec<String> = Vec::new();
        for f in r.conciliados.iter().chain(&r.vinculados) {
            if !compromissos.contains(&f.nome) {
                compromissos.push(f.nome.clone());
            }
        }
        Ok(Some(ResumoDosVigias {
            conciliados: r.conciliados.len(),
            vinculados: r.vinculados.len(),
            compromissos,
            perguntas: r.perguntas as usize,
            falhas: r.falhas.len(),
        }))
    }
}

/// `PRAGMA user_version`, sem abrir para escrever (e sem migrar).
fn versao_do_planejamento(arquivo: &Path) -> Result<u32, Falha> {
    let c = Connection::open_with_flags(arquivo, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Falha::Banco)?;
    c.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|_| Falha::Banco)?;
    c.query_row("PRAGMA user_version", [], |l| l.get(0))
        .map_err(|_| Falha::Banco)
}

/// O planejamento de `arquivo` com as fontes do cofre.
pub fn abrir(arquivo: &Path, cofre: &Path) -> Result<PlanejamentoSqlite, String> {
    let banco = Banco::abrir(arquivo).map_err(|e| e.to_string())?;
    let s = PlanejamentoSqlite::novo(banco, crate::mcp::saldos_do_cofre(cofre));
    let s = ligar_fontes(s, cofre);
    Ok(crate::script::com_calculo(s))
}

const USO: &str =
    "uso: sbf vigias rodar|propor|perguntas|luzes --inventario <pasta-do-cofre> [--simular]";

/// `sbf vigias ...`.
pub fn rodar(args: &[String]) -> ExitCode {
    match executar(args, &mut std::io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sbf vigias: {e}");
            ExitCode::FAILURE
        }
    }
}

fn executar(args: &[String], saida: &mut dyn Write) -> Result<(), String> {
    let (Some(sub), Some(cofre)) = (
        args.first().map(String::as_str),
        args.iter()
            .position(|a| a == "--inventario")
            .and_then(|i| args.get(i + 1)),
    ) else {
        return Err(USO.to_owned());
    };
    if !matches!(sub, "rodar" | "propor" | "perguntas" | "luzes") {
        return Err(USO.to_owned());
    }
    let cofre = Path::new(cofre);
    let arquivo = cofre.join("planejamento.sqlite");
    if !arquivo.is_file() {
        return Err("não há planejamento.sqlite nessa pasta".to_owned());
    }
    let simular = args.iter().any(|a| a == "--simular");
    // Quem só olha, ou ensaia, trabalha na cópia.
    let na_copia = simular || matches!(sub, "perguntas" | "luzes");
    let temporaria = na_copia
        .then(|| copiar(&arquivo))
        .transpose()
        .map_err(|e| format!("não copiei o planejamento: {e}"))?;
    let alvo = temporaria
        .as_ref()
        .map_or(arquivo, |t| t.path().join("planejamento.sqlite"));
    let mut s = abrir(&alvo, cofre)?;
    let hoje = Data::hoje_em_sao_paulo();
    let texto = match sub {
        "rodar" => texto_da_rodada(&mut s, hoje)?,
        "propor" => texto_dos_rascunhos(&mut s, hoje)?,
        "perguntas" => texto_das_perguntas(&s, hoje)?,
        _ => texto_das_luzes(&s, hoje)?,
    };
    if simular {
        writeln!(saida, "Ensaio: nada foi gravado no cofre.").map_err(|e| e.to_string())?;
    }
    saida.write_all(texto.as_bytes()).map_err(|e| e.to_string())
}

/// Uma cópia íntegra do planejamento numa pasta temporária (o original é aberto só para
/// leitura).
fn copiar(arquivo: &Path) -> Result<tempfile::TempDir, String> {
    let pasta = tempfile::tempdir().map_err(|e| e.to_string())?;
    let destino = pasta.path().join("planejamento.sqlite");
    let origem = Connection::open_with_flags(arquivo, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    origem
        .busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    origem
        .execute("VACUUM INTO ?1", [destino.to_string_lossy()])
        .map_err(|e| e.to_string())?;
    Ok(pasta)
}

fn nomes(s: &PlanejamentoSqlite) -> Result<HashMap<String, String>, String> {
    Ok(s.recorrentes(false)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|r| (r.id, r.nome))
        .collect())
}

fn texto_da_rodada(s: &mut PlanejamentoSqlite, hoje: Data) -> Result<String, String> {
    let r = s.rodar_vigias(hoje).map_err(|e| e.to_string())?;
    let mut t = String::new();
    for (titulo, feitos) in [
        ("Conciliados", &r.conciliados),
        ("Documentos vinculados", &r.vinculados),
    ] {
        t += &format!("{titulo}: {}\n", feitos.len());
        for f in feitos {
            t += &format!(
                "  {} · {:02}/{} · {}\n",
                f.nome,
                f.ocorrencia.competencia.mes,
                f.ocorrencia.competencia.ano,
                reais(f.valor)
            );
        }
    }
    for falha in &r.falhas {
        t += &format!("Não gravou: {falha}\n");
    }
    t += &format!("Perguntas em aberto: {}\n", r.perguntas);
    Ok(t)
}

fn texto_dos_rascunhos(s: &mut PlanejamentoSqlite, hoje: Data) -> Result<String, String> {
    let novos = s.propor_vigias(hoje).map_err(|e| e.to_string())?;
    let nomes = nomes(s)?;
    let mut linhas = String::new();
    let mut certeiros = 0;
    let recorrentes: Vec<String> = novos.iter().map(|n| n.recorrente.clone()).collect();
    let testes = s
        .pre_testes_dos_compromissos(&recorrentes, hoje)
        .map_err(|e| e.to_string())?;
    for (n, teste) in novos.iter().zip(testes) {
        certeiros += usize::from(teste.certeiro());
        linhas += &format!(
            "  {}: achou {} de {} meses, {} empate(s){}\n",
            nomes.get(&n.recorrente).unwrap_or(&n.recorrente),
            teste.achados,
            teste.meses,
            teste.empates,
            if teste.certeiro() { " · certeiro" } else { "" }
        );
        for v in &n.vigias {
            let quem = v.procura.quem();
            let procura = quem
                .nome
                .as_deref()
                .or(quem.texto.as_deref())
                .unwrap_or("o CPF/CNPJ de sempre");
            let faixa = v.faixa.map_or_else(String::new, |f| {
                format!(" · de {} a {}", reais(Some(f.de)), reais(Some(f.ate)))
            });
            linhas += &format!("    {procura}{faixa}\n");
        }
    }
    Ok(format!(
        "Compromissos com rascunho novo: {} · certeiros: {certeiros}\n{linhas}",
        novos.len()
    ))
}

fn texto_das_perguntas(s: &PlanejamentoSqlite, hoje: Data) -> Result<String, String> {
    let perguntas = s.perguntas(hoje).map_err(|e| e.to_string())?;
    let nomes = nomes(s)?;
    let mut t = format!("Perguntas em aberto: {}\n", perguntas.len());
    for p in perguntas {
        let motivo = match p.motivo {
            Motivo::Empate => "Empate",
            Motivo::ForaDaFaixa => "Fora da faixa",
            Motivo::Divergencia => "Divergência",
            Motivo::SemDono => "Sem dono",
            Motivo::Rascunho => "Rascunho",
        };
        let sobre = p.ocorrencia.as_ref().map_or_else(String::new, |o| {
            format!(
                " · {} {:02}/{}",
                nomes.get(&o.recorrente).unwrap_or(&o.recorrente),
                o.competencia.mes,
                o.competencia.ano
            )
        });
        t += &format!("{} {motivo}{sobre}\n", p.id);
        for a in &p.achados {
            t += &match a {
                Achado::Movimento(m) => format!(
                    "  extrato · {} · {} · {}\n",
                    m.data,
                    reais(Some(m.valor)),
                    m.descricao
                ),
                Achado::Documento(d) => format!(
                    "  documento · {} · {}\n",
                    d.nome,
                    d.valor
                        .map_or_else(|| "sem valor".to_owned(), |v| reais(Some(v)))
                ),
            };
        }
    }
    Ok(t)
}

fn texto_das_luzes(s: &PlanejamentoSqlite, hoje: Data) -> Result<String, String> {
    let ciclo = Periodo::Ciclo(Ciclo::da_data(hoje, DiaDeCorte::PADRAO));
    let linhas = s
        .controle(&ciclo, Filtro::Todos, None, hoje)
        .map_err(|e| e.to_string())?;
    let luz = |l: LuzDaProva| match l {
        LuzDaProva::SemVigia => "sem vigia".to_owned(),
        LuzDaProva::Achou => "achou".to_owned(),
        LuzDaProva::Procurando => "procurando".to_owned(),
        LuzDaProva::Cega { dias: None } => "cega (nunca coletou)".to_owned(),
        LuzDaProva::Cega { dias: Some(d) } => format!("cega há {d} dias"),
    };
    let mut t = String::new();
    for (id, l) in s.luzes(&ciclo, hoje).map_err(|e| e.to_string())? {
        let Some(o) = linhas
            .atrasadas_de_antes
            .iter()
            .chain(&linhas.linhas)
            .find(|o| o.id == id)
        else {
            continue;
        };
        t += &format!(
            "{} · {} · {} · banco: {} · documento: {}\n",
            o.nome,
            o.vencimento,
            reais(o.previsto),
            luz(l.banco),
            luz(l.documento)
        );
    }
    Ok(t)
}

/// O planejamento do cofre com o que os vigias e as luzes olham: o extrato, os documentos e,
/// fora do cofre, o estado das coletas.
pub fn ligar_fontes(s: PlanejamentoSqlite, cofre: &Path) -> PlanejamentoSqlite {
    let s = s
        .com_movimentos(crate::mcp::movimentos_do_cofre(cofre))
        .com_documentos(Box::new(DocumentosDoCofre::novo(cofre)));
    match pasta_das_coletas(cofre) {
        Some(pasta) => s.com_coletas(Box::new(Coletas { pasta })),
        None => s,
    }
}

/// O estado das coletas como [`ligar_fontes`] o vê.
pub fn coletas_do_cofre(cofre: &Path) -> Vec<ColetaDaFonte> {
    pasta_das_coletas(cofre).map_or_else(Vec::new, |pasta| Coletas { pasta }.coletas())
}

/// Onde o worker grava o estado das coletas.
#[cfg(not(test))]
fn pasta_das_coletas(cofre: &Path) -> Option<PathBuf> {
    crate::worker::pasta_de_dados(cofre).ok()
}

/// Teste nunca lê a pasta de dados de quem o roda.
#[cfg(test)]
fn pasta_das_coletas(cofre: &Path) -> Option<PathBuf> {
    Some(cofre.join("dados-de-teste"))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn a_rodada_do_worker_nao_migra_um_planejamento_antigo() {
        let cofre = tempfile::tempdir().expect("cofre");
        let mut rodada = VigiasReais {
            cofre: cofre.path().to_owned(),
        };
        assert_eq!(rodada.rodar(), Ok(None), "sem planejamento");
        let arquivo = cofre.path().join("planejamento.sqlite");
        let c = Connection::open(&arquivo).expect("criar");
        c.pragma_update(None, "user_version", 13).expect("versão");
        assert_eq!(rodada.rodar(), Ok(None));
        assert_eq!(versao_do_planejamento(&arquivo), Ok(13));
    }

    /// Um cofre fictício com um compromisso vigiado por documento e o comprovante dele.
    fn cofre_com_comprovante() -> tempfile::TempDir {
        use sbf_inventario::caixa_de_entrada::{self as caixa, Canal, Chegada, Estado, Leitura};
        use sbf_planejamento::{
            Alteracao, Autor, Centavos, Certeza, Competencia, EstadoDoVigia, Fonte, Frequencia,
            Natureza, NovoRecorrente, Prazo, Procura, Quem, Versao, Vigia,
        };
        let pasta = tempfile::tempdir().expect("cofre");
        let hoje = Data::hoje_em_sao_paulo();
        let mut inventario =
            sbf_inventario::banco::Inventario::abrir(pasta.path().join("inventario.sqlite"))
                .expect("inventário");
        inventario
            .migrar(pasta.path().join("copia.sqlite"))
            .expect("migrar");
        let c = Connection::open(pasta.path().join("inventario.sqlite")).expect("abrir");
        caixa::registrar(
            &c,
            &Leitura {
                content_hash: "a".repeat(64),
                nome: "comprovante-ficticio.pdf".into(),
                tipo: Some("Comprovante".into()),
                resumo: None,
                estado: Estado::Pronto,
            },
            &Chegada {
                canal: Canal::Telegram,
                reabrir: false,
            },
        )
        .expect("caixa");
        let mut s = PlanejamentoSqlite::novo(
            Banco::abrir(pasta.path().join("planejamento.sqlite")).expect("banco"),
            Box::new(sbf_planejamento::SemSaldos),
        );
        let competencia = Competencia::de_data(hoje);
        let id = s
            .aplicar(
                Alteracao::CriarRecorrente {
                    recorrente: NovoRecorrente {
                        nome: "Compromisso Exemplo".into(),
                        grupo: "Geral".into(),
                        subgrupo: None,
                        posicao: 1,
                        natureza: Natureza::Saida,
                        prazo: Prazo::SemFim,
                        primeira_versao: Versao {
                            id: String::new(),
                            desde: competencia,
                            valor: Some(Centavos(5_000)),
                            certeza: Certeza::Confirmado,
                            fonte: Fonte::Usuario,
                            frequencia: Frequencia::Mensal {
                                dia: hoje.dia.min(28),
                            },
                            conta: None,
                            centro: None,
                            fornecedor: None,
                            categoria: None,
                            nota: None,
                        },
                    },
                    origem: None,
                },
                Autor::Usuario,
            )
            .expect("criar")
            .alvo;
        s.aplicar(
            Alteracao::DefinirVigias {
                recorrente: id,
                desde: competencia,
                vigias: Some(vec![Vigia {
                    id: "v1".into(),
                    estado: EstadoDoVigia::Ativo,
                    procura: Procura::Documento {
                        tipo: None,
                        quem: Quem {
                            texto: Some("comprovante ficticio".into()),
                            ..Quem::default()
                        },
                    },
                    faixa: None,
                }]),
            },
            Autor::Usuario,
        )
        .expect("vigiar");
        pasta
    }

    #[test]
    fn o_ensaio_mostra_o_que_faria_e_nao_grava_nada() {
        let cofre = cofre_com_comprovante();
        let arquivo = cofre.path().join("planejamento.sqlite");
        let antes = std::fs::read(&arquivo).expect("ler");
        let args = |sub: &str, simular: bool| {
            let mut a = vec![
                sub.to_owned(),
                "--inventario".to_owned(),
                cofre.path().to_string_lossy().into_owned(),
            ];
            a.extend(simular.then(|| "--simular".to_owned()));
            a
        };
        let rodar = |a: Vec<String>| {
            let mut saida = Vec::new();
            executar(&a, &mut saida).expect("executar");
            String::from_utf8(saida).expect("texto")
        };
        let ensaio = rodar(args("rodar", true));
        assert!(ensaio.contains("Documentos vinculados: 1"), "{ensaio}");
        assert!(ensaio.contains("Compromisso Exemplo"), "{ensaio}");
        assert_eq!(std::fs::read(&arquivo).expect("ler"), antes);
        rodar(args("propor", true));
        rodar(args("perguntas", false));
        assert!(rodar(args("luzes", false)).contains("documento: procurando"));
        assert_eq!(std::fs::read(&arquivo).expect("ler"), antes);
        // De verdade grava, e na segunda vez não há mais o que fazer.
        assert!(rodar(args("rodar", false)).contains("Documentos vinculados: 1"));
        assert!(rodar(args("rodar", false)).contains("Documentos vinculados: 0"));
        assert!(rodar(args("luzes", false)).contains("documento: achou"));
    }

    #[test]
    fn a_conta_da_pluggy_vem_do_id_da_fonte() {
        let pasta = tempfile::tempdir().expect("pasta");
        std::fs::write(
            pasta.path().join("worker-estado.json"),
            r#"{"fontes":{"pluggy":{"dado_ate":10},
                "pluggy:BANCO EXEMPLO Poupança · 0001-2":{"dado_ate":20},
                "telegram":{"ultimo_erro":"externo"}}}"#,
        )
        .expect("gravar");
        let coletas = Coletas {
            pasta: pasta.path().to_owned(),
        }
        .coletas();
        let da = |id: &str| coletas.iter().find(|c| c.fonte == id).expect("fonte");
        assert_eq!(da("pluggy").conta_do_extrato, None);
        let conta = da("pluggy:BANCO EXEMPLO Poupança · 0001-2");
        assert_eq!(
            conta.conta_do_extrato.as_deref(),
            Some("BANCO EXEMPLO Poupança · 0001-2")
        );
        assert_eq!(conta.dado_ate, Some(20));
        assert_eq!(da("telegram").erro.as_deref(), Some("externo"));
    }
}
