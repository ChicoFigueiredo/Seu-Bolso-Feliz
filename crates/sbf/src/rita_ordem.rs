//! `sbf rita ordem --inventario <cofre> "<texto>"`: ensaia uma ordem à Rita (spec 18, F2) pelo
//! terminal, sem Hub. Serve ao supervisor para ensaiar numa CÓPIA do cofre.
//!
//! ```text
//! sbf rita ordem --inventario <cofre> [--seco] [--dia AAAA-MM-DD] [--id <ordem>]
//!                [--ocorrencia <id>] "<texto>"
//! ```
//!
//! Com `--seco` um provedor falso só mostra o que SERIA enviado (já mascarado) e nada sai: o
//! planejamento só é lido. Sem `--seco`, as chaves vêm do Chaveiro (Anthropic, com reserva no
//! OpenRouter), cada envio grava a linha de `saida_ia` antes de sair, há backup antes da
//! primeira escrita e o que a Rita aplica ou propõe é gravado de verdade no planejamento do
//! cofre. Nunca imprime chave nem o conteúdo de documento.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use sbf_ia::{
    Consumo, ErroDeIa, Mensagem, NaturezaDoCusto, PedidoDeConversa, ProvedorDeConversa, Registro,
    RegistroFalso, RespostaDeConversa,
};
use sbf_mcp::backup::{Backups, Qual};
use sbf_planejamento::{Banco, Data, PlanejamentoSqlite};
use sbf_reconhecimento::regras::ARQUIVO_DAS_REGRAS;
use sbf_regras::catalogo::Catalogo;
use sbf_rita::GuardaDeProvedores;
use sbf_rita::ordens::{
    CadeiaDeProvedores, ConfiguracaoDasOrdens, FerramentasSqlite, Ordem, PadroesDoCofre,
    RespostaDaOrdem, processar,
};
use sha2::{Digest, Sha256};

pub const AJUDA: &str = "\
uso: sbf rita ordem --inventario <cofre> [opções] \"<texto da ordem>\"

  --inventario <cofre>   a pasta do cofre (padrão: FINANCAS_DIR); use uma CÓPIA para ensaiar
  --seco                 não envia nada: mostra o que seria enviado (mascarado) e só lê o cofre
  --dia AAAA-MM-DD       o dia do envio, o \"hoje\" da ordem (padrão: hoje em São Paulo)
  --id <ordem>           o id da ordem (padrão: um resumo do texto e do dia; repetir a mesma
                         ordem não soma o pagamento duas vezes)
  --ocorrencia <id>      a ocorrência que a tela do usuário mostrava

Sem --seco: a Rita APLICA pagamento informado e vínculo de documento (autor rita, com Desfazer)
e PROPÕE o resto (fica em propostas do planejamento até o usuário aprovar). Backup antes da
primeira escrita; uma linha em saida_ia (rita-celular, Parcial) antes de cada envio.";

#[derive(Debug, Default, PartialEq, Eq)]
struct Linha {
    cofre: Option<PathBuf>,
    seco: bool,
    dia: Option<String>,
    id: Option<String>,
    ocorrencia: Option<String>,
    texto: Option<String>,
    ajuda: bool,
}

fn separar(args: &[String]) -> Result<Linha, String> {
    let mut l = Linha::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let valor = |i: usize| {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{a} pede um valor"))
        };
        match a {
            "--ajuda" | "--help" | "-h" => l.ajuda = true,
            "--seco" => l.seco = true,
            "--inventario" => {
                l.cofre = Some(PathBuf::from(valor(i)?));
                i += 1;
            }
            "--dia" => {
                l.dia = Some(valor(i)?);
                i += 1;
            }
            "--id" => {
                l.id = Some(valor(i)?);
                i += 1;
            }
            "--ocorrencia" => {
                l.ocorrencia = Some(valor(i)?);
                i += 1;
            }
            outro if outro.starts_with("--") => {
                return Err(format!("argumento desconhecido: {outro}"));
            }
            outro => {
                if l.texto.replace(outro.to_owned()).is_some() {
                    return Err("a ordem vem entre aspas, uma vez só".to_owned());
                }
            }
        }
        i += 1;
    }
    Ok(l)
}

/// O provedor do `--seco`: mostra o que receberia (já mascarado) e responde que nada foi
/// enviado. Nunca sai da máquina.
struct ProvedorSeco;

impl ProvedorDeConversa for ProvedorSeco {
    fn nome(&self) -> String {
        "seco".to_owned()
    }

    fn modelo(&self) -> String {
        "ensaio-a-seco".to_owned()
    }

    fn natureza_do_custo(&self) -> NaturezaDoCusto {
        NaturezaDoCusto::Zero
    }

    fn conversar(
        &self,
        pedido: &PedidoDeConversa,
        _cancelar: &AtomicBool,
    ) -> Result<RespostaDeConversa, ErroDeIa> {
        println!("\n== O que SERIA enviado (já mascarado; nada saiu) ==");
        for m in &pedido.mensagens {
            match m {
                Mensagem::Sistema(t) => println!("[instruções da Rita: {} caracteres]", t.len()),
                Mensagem::Usuario(t) => println!("[usuário]\n{t}"),
                Mensagem::Assistente { texto, chamadas } => {
                    println!(
                        "[assistente] {} ({} chamadas)",
                        texto.as_deref().unwrap_or(""),
                        chamadas.len()
                    );
                }
                Mensagem::Ferramenta { nome, conteudo, .. } => {
                    println!("[resultado de {nome}]\n{conteudo}");
                }
            }
        }
        let nomes: Vec<&str> = pedido.ferramentas.iter().map(|f| f.nome.as_str()).collect();
        println!("[ferramentas oferecidas: {}]", nomes.join(", "));
        Ok(RespostaDeConversa {
            texto: Some("(ensaio a seco: nada foi enviado ao provedor)".to_owned()),
            chamadas: Vec::new(),
            consumo: Consumo::default(),
            modelo: self.modelo(),
            custo_ausente: false,
        })
    }
}

fn custo_texto(r: &RespostaDaOrdem) -> String {
    let usd = r.custo.custo_dezmilesimos_usd;
    match r.custo.natureza {
        NaturezaDoCusto::Zero => "sem custo".to_owned(),
        NaturezaDoCusto::Nominal => format!("nominal US$ {}.{:04}", usd / 10_000, usd % 10_000),
        NaturezaDoCusto::Real => format!("US$ {}.{:04}", usd / 10_000, usd % 10_000),
        NaturezaDoCusto::NaoInformado => "custo não informado pelo provedor".to_owned(),
    }
}

fn imprimir(r: &RespostaDaOrdem) {
    println!("\n== Resposta ==\n{}", r.mensagem);
    for a in &r.aplicadas {
        println!("  aplicada: {} (alteração {})", a.descricao, a.alteracao_id);
    }
    for p in &r.propostas {
        println!(
            "  proposta {}: {}{}",
            p.proposta_id,
            p.descricao,
            if p.sugeridos.is_empty() {
                String::new()
            } else {
                format!(" [sugerido: {}]", p.sugeridos.join(", "))
            }
        );
    }
    for q in &r.perguntas {
        println!("  pergunta {}: {}", q.id, q.texto);
        for o in &q.opcoes {
            println!("    - {} ({})", o.rotulo, o.id);
        }
    }
    let c = &r.custo;
    println!(
        "\n{} chamadas de ferramenta · {} ao modelo · tokens {} entrada / {} saída · {} · {} {}{}",
        c.chamadas_de_ferramenta,
        c.chamadas_ao_modelo,
        c.tokens_entrada,
        c.tokens_saida,
        custo_texto(r),
        c.provedor,
        c.modelo,
        if c.usou_reserva { " (reserva)" } else { "" }
    );
}

fn id_padrao(texto: &str, dia: Data) -> String {
    let h = Sha256::digest(format!("{dia}|{texto}").as_bytes());
    let hex: String = h.iter().take(5).map(|b| format!("{b:02x}")).collect();
    format!("ensaio-{hex}")
}

fn executar(l: &Linha) -> Result<(), String> {
    let cofre = l
        .cofre
        .clone()
        .or_else(|| std::env::var_os("FINANCAS_DIR").map(PathBuf::from))
        .ok_or("falta --inventario <cofre>")?;
    if !cofre.is_dir() {
        return Err(format!("{} não é uma pasta de cofre", cofre.display()));
    }
    let texto = l.texto.as_deref().ok_or("falta a ordem, entre aspas")?;
    let dia = match l.dia.as_deref() {
        Some(d) => Data::de_iso(d).ok_or("--dia deve ser AAAA-MM-DD")?,
        None => Data::hoje_em_sao_paulo(),
    };
    let arquivo = cofre.join("planejamento.sqlite");
    if !arquivo.is_file() {
        return Err(format!("{} não existe", arquivo.display()));
    }
    let mut ordem = Ordem::nova(
        l.id.clone().unwrap_or_else(|| id_padrao(texto, dia)),
        texto,
        dia,
    );
    ordem.ocorrencia.clone_from(&l.ocorrencia);

    // O registro e o provedor primeiro: sem eles nada é aberto para escrita.
    let (cadeia, registro): (CadeiaDeProvedores, Box<dyn Registro>) = if l.seco {
        (
            CadeiaDeProvedores::nova(Arc::new(ProvedorSeco), None),
            Box::new(RegistroFalso::novo()),
        )
    } else {
        // ADR-015: sem o registro do que sai, nada é enviado.
        let registro = sbf_rita::abrir_registro(&cofre).map_err(|e| e.to_string())?;
        let chaveiro = sbf_chaveiro::Chaveiro::abrir_na_pasta_padrao()
            .map_err(|e| format!("chaveiro: {e}"))?;
        let config = ConfiguracaoDasOrdens::ler(&chaveiro);
        let guarda: Arc<dyn GuardaDeProvedores> = Arc::new(chaveiro);
        let cadeia =
            CadeiaDeProvedores::do_chaveiro(&guarda, &config).map_err(|e| e.to_string())?;
        (cadeia, Box::new(registro))
    };

    if !l.seco {
        Backups::novo(&cofre).antes_de_escrever(Qual::Planejamento)?;
    }
    let banco = Banco::abrir(&arquivo).map_err(|e| e.to_string())?;
    let mut plano = crate::script::com_calculo(
        PlanejamentoSqlite::novo(banco, crate::mcp::saldos_do_cofre(&cofre))
            .com_movimentos(crate::mcp::movimentos_do_cofre(&cofre)),
    );
    let centros = FerramentasSqlite::centros_em_uso(&plano)?;
    println!(
        "Rita · ordem {} · dia {dia}{}",
        ordem.id,
        if l.seco { " · a seco" } else { "" }
    );
    let mut ferramentas = FerramentasSqlite::novo(&mut plano, centros);
    // O catálogo de padrões do cofre: de onde sai o ID do Pix dos comprovantes já ligados e
    // onde o rascunho de padrão da Rita é gravado (só rascunho: quem ativa é o usuário, na
    // janela). A seco não escreve nada, então não abre nem cria o catálogo.
    let mut padroes;
    let ids_do_pix;
    if !l.seco {
        Backups::novo(&cofre).antes_de_escrever(Qual::Regras)?;
        padroes = PadroesDoCofre::abrir(&cofre)?;
        ids_do_pix = Catalogo::abrir(&cofre.join(ARQUIVO_DAS_REGRAS)).map_err(|e| e.to_string())?;
        ferramentas = ferramentas
            .com_padroes(&mut padroes)
            .com_ids_do_pix(&ids_do_pix);
    }
    // `processar` pede `&mut dyn Registro`: o Box vira essa referência.
    let mut registro = registro;
    let resposta = processar(&ordem, &mut ferramentas, &cadeia, registro.as_mut())
        .map_err(|e| e.to_string())?;
    imprimir(&resposta);
    Ok(())
}

pub fn rodar(args: &[String]) -> ExitCode {
    let l = match separar(args) {
        Ok(l) => l,
        Err(m) => {
            eprintln!("sbf: {m}\n{AJUDA}");
            return ExitCode::from(2);
        }
    };
    if l.ajuda || args.is_empty() {
        println!("{AJUDA}");
        return ExitCode::SUCCESS;
    }
    match executar(&l) {
        Ok(()) => ExitCode::SUCCESS,
        Err(m) => {
            eprintln!("sbf: {m}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn separa_as_opcoes_e_o_texto() {
        let l = separar(&s(&[
            "--inventario",
            "/c",
            "--seco",
            "--dia",
            "2026-12-01",
            "Paguei a DigitalOcean",
        ]))
        .unwrap();
        assert!(l.seco);
        assert_eq!(l.dia.as_deref(), Some("2026-12-01"));
        assert_eq!(l.texto.as_deref(), Some("Paguei a DigitalOcean"));
        assert!(separar(&s(&["--bobagem"])).is_err());
        assert!(separar(&s(&["um", "dois"])).is_err());
        assert!(separar(&s(&["--dia"])).is_err());
    }

    #[test]
    fn o_id_padrao_repete_para_a_mesma_ordem_e_muda_com_o_dia() {
        let d1 = Data::nova(2026, 12, 1).unwrap();
        let d2 = Data::nova(2026, 12, 2).unwrap();
        assert_eq!(id_padrao("x", d1), id_padrao("x", d1));
        assert_ne!(id_padrao("x", d1), id_padrao("x", d2));
        assert_ne!(id_padrao("x", d1), id_padrao("y", d1));
    }

    #[test]
    fn a_seco_nao_exige_chaveiro_e_so_mostra_o_mascarado() {
        let pasta = tempfile::tempdir().unwrap();
        {
            // Um planejamento vazio: o ensaio a seco só lê.
            Banco::abrir(pasta.path().join("planejamento.sqlite")).unwrap();
        }
        let l = Linha {
            cofre: Some(pasta.path().to_path_buf()),
            seco: true,
            dia: Some("2026-12-01".into()),
            texto: Some("Paguei a DigitalOcean, cpf 123.456.789-09".into()),
            ..Linha::default()
        };
        executar(&l).expect("ensaio a seco");
    }
}
