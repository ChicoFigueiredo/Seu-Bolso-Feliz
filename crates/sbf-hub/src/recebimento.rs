//! O laço dos envios do celular (spec 18, F3): long-poll de `shares/next`, download, conferência
//! de tamanho e `sha256`, o [`RecebedorDeEnvios`] grava no cofre e **só então** o `ack`.
//!
//! Roda numa thread própria, com o cliente (e o token) próprios: o long-poll das ações e o dos
//! envios nunca esperam um pelo outro.
//!
//! - Falha que passa (rede, 5xx, banco ocupado): não confirma; o Gateway entrega de novo depois do
//!   prazo (5 min) e o recebedor é idempotente.
//! - Falha que não passa (link, tipo fora da lista, arquivo grande, arquivo diferente do enviado
//!   3 vezes, recusa do recebedor): `ack` `rejected` com um motivo curto, sem conteúdo.
//! - Nada de conteúdo em log: só rótulos fixos e, no envio confirmado, o tamanho e o tipo.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sbf_livro::Data;
use sha2::{Digest, Sha256};

use crate::cliente::{ClienteHub, EnvioRecebido, ErroDoGateway, MAXIMO_DO_ARQUIVO};
use crate::envio::{EnvioParaGravar, ErroDoRecebimento, RecebedorDeEnvios, mime_aceito};
use crate::formato::instante_de_iso;
use crate::ponte::{Config, Ponte, Relogio};

/// Quantas vezes o arquivo pode chegar diferente do enviado antes de o envio ser rejeitado.
pub const TENTATIVAS_DO_ARQUIVO: u8 = 3;
/// O maior texto de OCR que o contrato aceita.
const MAXIMO_DO_OCR: usize = 20_000;

pub(crate) struct Recebimento<'a> {
    pub ponte: &'a Ponte,
    pub config: &'a Config,
    pub cliente: ClienteHub,
    pub recebedor: Box<dyn RecebedorDeEnvios>,
    pub relogio: &'a dyn Relogio,
    pub parar: &'a AtomicBool,
    /// O laço das ações terminou: este também termina.
    pub encerrar: &'a AtomicBool,
    pub tentativas: HashMap<String, u8>,
}

fn hexa(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// O nome do arquivo, sem pastas nem caracteres de controle, em até 255 bytes. Sem nome que
/// preste, `comprovante` com a extensão do tipo.
fn nome_seguro(nome: &str, mime: &str) -> String {
    let base = nome
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    let base = base.trim().trim_start_matches('.').to_owned();
    let base: String = if base.len() > 255 {
        base.chars().take(120).collect()
    } else {
        base
    };
    if base.is_empty() {
        let ext = match mime {
            "image/jpeg" => "jpg",
            "image/png" => "png",
            "image/webp" => "webp",
            _ => "pdf",
        };
        format!("comprovante.{ext}")
    } else {
        base
    }
}

impl Recebimento<'_> {
    fn parado(&self) -> bool {
        self.parar.load(Ordering::Relaxed) || self.encerrar.load(Ordering::Relaxed)
    }

    fn dormir(&self, ms: u64) {
        let mut falta = ms;
        while falta > 0 && !self.parado() {
            let fatia = falta.min(50);
            std::thread::sleep(Duration::from_millis(fatia));
            falta -= fatia;
        }
    }

    pub(crate) fn rodar(&mut self) {
        let mut falhas: u32 = 0;
        let mut avisou_autorizacao = false;
        while !self.parado() {
            match self.cliente.proximo_envio(self.config.espera_ms) {
                Ok(None) => falhas = 0,
                Ok(Some(envio)) => {
                    falhas = 0;
                    avisou_autorizacao = false;
                    self.tratar(&envio);
                }
                // A ponte principal já diz isto e para; aqui só não há mais o que fazer.
                Err(ErroDoGateway::CredencialRecusada) => return,
                Err(ErroDoGateway::NaoAutorizado) => {
                    // A credencial não tem `shares.consume` (ou o plugin não recebeu o
                    // `share.receive`): as ações e as Telas seguem; os envios esperam.
                    if !avisou_autorizacao {
                        avisou_autorizacao = true;
                        self.ponte.evento("envios_nao_autorizado");
                    }
                    self.dormir(self.config.recuo_maximo_ms);
                }
                Err(_) => {
                    falhas = falhas.saturating_add(1);
                    let passo = falhas.saturating_sub(1).min(16);
                    let ms = self
                        .config
                        .recuo_inicial_ms
                        .saturating_mul(1u64 << passo)
                        .min(self.config.recuo_maximo_ms);
                    self.dormir(ms);
                }
            }
        }
    }

    /// Não confirma nem rejeita: o Gateway entrega de novo depois do prazo.
    fn adiar(&self) {
        self.ponte.evento("envio_adiado");
        // Sem isto um Gateway que reentrega logo (o falso dos testes) viraria um laço quente.
        self.dormir(self.config.recuo_inicial_ms);
    }

    fn rejeitar(&mut self, id: &str, motivo: &str) {
        match self.cliente.rejeitar_envio(id, motivo) {
            Ok(()) => {
                self.tentativas.remove(id);
                self.ponte.evento("envio_rejeitado");
            }
            Err(_) => self.adiar(),
        }
    }

    /// O arquivo não bateu com o que o aparelho enviou: tenta de novo na próxima entrega; na
    /// terceira, rejeita.
    fn divergiu(&mut self, id: &str, motivo: &str) {
        let n = self.tentativas.entry(id.to_owned()).or_insert(0);
        *n += 1;
        if *n >= TENTATIVAS_DO_ARQUIVO {
            self.rejeitar(id, motivo);
        } else {
            self.adiar();
        }
    }

    fn confirmar(&mut self, id: &str, tamanho: usize, mime: &'static str) {
        match self.cliente.confirmar_envio(id) {
            Ok(()) => {
                self.tentativas.remove(id);
                self.ponte.envio_recebido(tamanho, mime);
            }
            // O Gateway não conhece mais o envio (já confirmado e limpo): está guardado, basta.
            Err(ErroDoGateway::NaoEncontrado) => {
                self.tentativas.remove(id);
            }
            Err(_) => self.adiar(),
        }
    }

    fn tratar(&mut self, envio: &EnvioRecebido) {
        let id = envio.id.as_str();
        let Some(arquivo) = &envio.arquivo else {
            self.rejeitar(id, "o SBF só recebe imagem e PDF; link não vai para cá");
            return;
        };
        let Some(mime) = mime_aceito(&arquivo.mime) else {
            self.rejeitar(id, "o SBF só recebe imagem e PDF");
            return;
        };
        if arquivo.tamanho == 0 || arquivo.tamanho > MAXIMO_DO_ARQUIVO as u64 {
            self.rejeitar(id, "o arquivo é vazio ou passa de 8 MiB");
            return;
        }
        let bytes = match self.cliente.baixar_arquivo(id) {
            Ok(b) => b,
            Err(ErroDoGateway::NaoEncontrado | ErroDoGateway::Resposta) => {
                self.divergiu(id, "o arquivo não estava mais no Gateway");
                return;
            }
            Err(_) => {
                self.adiar();
                return;
            }
        };
        let sha = hexa(&Sha256::digest(&bytes));
        if bytes.len() as u64 != arquivo.tamanho || sha != arquivo.sha256.to_ascii_lowercase() {
            self.divergiu(id, "o arquivo chegou diferente do enviado");
            return;
        }
        let agora_s = self.relogio.agora_ms().div_euclid(1000);
        let enviado_em = envio
            .enviado_em
            .as_deref()
            .and_then(instante_de_iso)
            .unwrap_or(agora_s);
        let texto_do_ocr: Option<String> = envio
            .texto_do_ocr
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(MAXIMO_DO_OCR).collect());
        let nota = envio
            .nota
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty());
        let nome = nome_seguro(&arquivo.nome, mime);
        let para_gravar = EnvioParaGravar {
            id,
            nome: &nome,
            mime,
            bytes: &bytes,
            sha256: &sha,
            texto_do_ocr: texto_do_ocr.as_deref(),
            capturado_em: envio.capturado_em.as_deref().and_then(instante_de_iso),
            enviado_em,
            dia_do_envio: Data::de_instante_em_sao_paulo(enviado_em),
            nota,
        };
        match self.recebedor.receber(&para_gravar) {
            Ok(()) => self.confirmar(id, bytes.len(), mime),
            Err(ErroDoRecebimento::Transitorio) => self.adiar(),
            Err(ErroDoRecebimento::Permanente(motivo)) => self.rejeitar(id, &motivo),
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn o_nome_perde_pastas_controles_e_o_ponto_da_frente() {
        assert_eq!(
            nome_seguro("comprovante.jpg", "image/jpeg"),
            "comprovante.jpg"
        );
        assert_eq!(nome_seguro("../../etc/passwd", "image/png"), "passwd");
        assert_eq!(nome_seguro("a\\b\\c.pdf", "application/pdf"), "c.pdf");
        assert_eq!(nome_seguro(".oculto.png", "image/png"), "oculto.png");
        assert_eq!(nome_seguro("x\u{0}y\n.jpg", "image/jpeg"), "xy.jpg");
        assert_eq!(nome_seguro("   ", "application/pdf"), "comprovante.pdf");
        assert_eq!(nome_seguro("", "image/webp"), "comprovante.webp");
        assert!(nome_seguro(&"a".repeat(400), "image/png").len() <= 255);
    }
}
